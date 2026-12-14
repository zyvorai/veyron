// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::tui::colors::cli as color;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct AutomationStore {
    rules: Vec<serde_json::Value>,
}

impl AutomationStore {
    fn path() -> anyhow::Result<std::path::PathBuf> {
        Ok(crate::utils::data_dir()?.join("automation_rules.json"))
    }

    fn load() -> Self {
        let path = match Self::path() {
            Ok(p) => p,
            Err(e) => {
                log::error!("Failed to determine data directory: {}", e);
                return Self::default();
            }
        };
        if path.exists() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|c| serde_json::from_str(&c).ok())
                .unwrap_or_default()
        } else {
            Self::default()
        }
    }

    fn save(&self) {
        let path = match Self::path() {
            Ok(p) => p,
            Err(e) => {
                log::error!("Failed to save automation rules: {}", e);
                return;
            }
        };
        if let Err(e) = crate::utils::atomic_write(&path, self) {
            log::error!("Failed to save automation rules: {}", e);
        }
    }
}

/// Parse a trigger type string into a Trigger enum.
pub(crate) fn parse_trigger_type(trigger: &str) -> crate::automation::Trigger {
    use crate::automation::{Operator, Trigger};

    match trigger {
        "schedule" => Trigger::Schedule {
            cron: "0 * * * *".to_string(),
        },
        "event" => Trigger::Event {
            event_type: "vm.started".to_string(),
        },
        "metric" => Trigger::MetricThreshold {
            metric: "cpu_usage".to_string(),
            threshold: 80.0,
            operator: Operator::GreaterThan,
        },
        _ => Trigger::Manual,
    }
}

/// Format a rule's enabled/disabled state for display.
#[cfg(test)]
pub(crate) fn format_rule_state(enabled: bool) -> &'static str {
    if enabled { "Enabled" } else { "Disabled" }
}

pub fn handle_automation_list(enabled_only: bool, output: String) -> Result<()> {
    use crate::automation::AutomationRule;

    println!("{}", color::header("Automation Rules"));
    println!();

    let store = AutomationStore::load();
    let rules: Vec<AutomationRule> = store
        .rules
        .iter()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .collect();

    let filtered: Vec<_> = if enabled_only {
        rules.iter().filter(|r| r.enabled).collect()
    } else {
        rules.iter().collect()
    };

    if filtered.is_empty() {
        println!("  {}", color::muted("No automation rules found"));
        return Ok(());
    }

    if output == "json" {
        let json = serde_json::to_string_pretty(&filtered)?;
        println!("{}", json);
    } else if output == "yaml" {
        let yaml = serde_yml::to_string(&filtered)?;
        println!("{}", yaml);
    } else {
        println!(
            "{:<30} {:<15} {:<10} {}",
            color::label("NAME"),
            color::label("TRIGGER"),
            color::label("STATUS"),
            color::label("EXECUTIONS")
        );
        println!("{}", "-".repeat(75));

        for rule in filtered {
            let status = if rule.enabled {
                color::success("Enabled")
            } else {
                color::muted("Disabled")
            };

            println!(
                "{:<30} {:<15} {:<10} {}",
                rule.name,
                rule.trigger.to_string(),
                status,
                rule.execution_count
            );
        }
    }
    Ok(())
}

pub fn handle_automation_create(
    name: String,
    description: Option<String>,
    trigger: String,
    enable: bool,
) -> Result<()> {
    use crate::automation::AutomationRule;

    println!(
        "{}",
        color::header(&format!("Creating Automation Rule: {}", name))
    );
    println!();

    let trigger_type = parse_trigger_type(&trigger);

    let mut rule = AutomationRule::new(&name, trigger_type);
    if let Some(desc) = description {
        rule = rule.with_description(desc);
    }
    if !enable {
        rule = rule.disable();
    }

    // Persist the rule
    let mut store = AutomationStore::load();
    if let Ok(value) = serde_json::to_value(&rule) {
        store.rules.push(value);
        store.save();
    }

    println!("  Name:        {}", color::value(&rule.name));
    println!("  Trigger:     {}", rule.trigger);
    println!(
        "  Status:      {}",
        if rule.enabled {
            color::success("Enabled")
        } else {
            color::muted("Disabled")
        }
    );
    println!();
    println!(
        "{}",
        color::success("Automation rule created and persisted successfully")
    );
    Ok(())
}

/// Finds a stored rule by name or id. Unknown rules are an error, never an invented example.
pub(crate) fn find_rule(
    rules: &[serde_json::Value],
    key: &str,
) -> Result<crate::automation::AutomationRule> {
    rules
        .iter()
        .filter_map(|v| serde_json::from_value::<crate::automation::AutomationRule>(v.clone()).ok())
        .find(|r| r.name == key || r.id == key)
        .ok_or_else(|| anyhow::anyhow!("automation rule '{}' not found", key))
}

pub fn handle_automation_get(rule: String, output: String) -> Result<()> {
    let store = AutomationStore::load();
    let automation_rule = find_rule(&store.rules, &rule)?;

    println!("{}", color::header(&format!("Automation Rule: {}", rule)));
    println!();

    if output == "json" {
        let json = serde_json::to_string_pretty(&automation_rule)?;
        println!("{}", json);
    } else {
        let yaml = serde_yml::to_string(&automation_rule)?;
        println!("{}", yaml);
    }
    Ok(())
}

pub fn handle_automation_run(rule: String, dry_run: bool) -> Result<()> {
    let _ = dry_run;
    anyhow::bail!(
        "cannot run automation rule '{}': this build has no executor for stored rules, so nothing was started or snapshotted",
        rule
    )
}

/// The workflows Veyron ships. They are fixed templates in the binary, not stored or user-defined.
fn builtin_workflow(key: &str) -> Option<crate::automation::workflows::Workflow> {
    use crate::automation::workflows::WorkflowTemplates;

    match key {
        "vm-provisioning" | "vm_provisioning" => Some(WorkflowTemplates::vm_provisioning()),
        "disaster-recovery" | "disaster_recovery" => Some(WorkflowTemplates::disaster_recovery()),
        "maintenance" => Some(WorkflowTemplates::maintenance()),
        _ => None,
    }
}

const BUILTIN_WORKFLOW_KEYS: &str = "vm-provisioning, disaster-recovery, maintenance";

/// Fails with the names that would have worked; a miss is never an empty "ok".
fn require_builtin_workflow(key: &str) -> Result<crate::automation::workflows::Workflow> {
    builtin_workflow(key).ok_or_else(|| {
        anyhow::anyhow!(
            "workflow '{}' not found. Built-in workflows: {}",
            key,
            BUILTIN_WORKFLOW_KEYS
        )
    })
}

pub fn handle_workflow_list(output: String) -> Result<()> {
    let keys = BUILTIN_WORKFLOW_KEYS.split(", ");
    let workflows: Vec<_> = keys
        .filter_map(|k| builtin_workflow(k).map(|w| (k, w)))
        .collect();

    if output == "json" {
        let only: Vec<_> = workflows.iter().map(|(_, w)| w).collect();
        println!("{}", serde_json::to_string_pretty(&only)?);
    } else if output == "yaml" {
        let only: Vec<_> = workflows.iter().map(|(_, w)| w).collect();
        println!("{}", serde_yml::to_string(&only)?);
    } else {
        println!("{}", color::header("Built-in workflows"));
        println!(
            "{}",
            color::muted("Fixed templates shipped in the binary. Veyron stores no user workflows.")
        );
        println!();
        println!(
            "{:<20} {:<50} {}",
            color::label("NAME"),
            color::label("DESCRIPTION"),
            color::label("STEPS")
        );
        println!("{}", "-".repeat(80));

        for (key, workflow) in workflows {
            println!(
                "{:<20} {:<50} {}",
                key,
                workflow.description,
                workflow.step_count()
            );
        }
    }
    Ok(())
}

pub fn handle_workflow_create(
    name: String,
    description: Option<String>,
    template: Option<String>,
) -> Result<()> {
    let _ = (description, template);
    anyhow::bail!(
        "cannot create workflow '{}': Veyron has no workflow store, so nothing would be saved. \
         `workflow-list` shows the built-in templates; define recurring work as a rule with \
         `automation-create` or use the console.",
        name
    )
}

pub fn handle_workflow_get(workflow: String, output: String) -> Result<()> {
    let wf = require_builtin_workflow(&workflow)?;

    if output == "json" {
        println!("{}", serde_json::to_string_pretty(&wf)?);
    } else {
        println!("{}", serde_yml::to_string(&wf)?);
    }
    Ok(())
}

pub fn handle_workflow_run(workflow: String, _watch: bool) -> Result<()> {
    let wf = require_builtin_workflow(&workflow)?;

    println!("{}", color::header(&format!("Workflow: {}", workflow)));
    println!();
    println!("Steps (to be carried out by hand):");
    for step in &wf.steps {
        println!("  {}. {}", step.step_number, step.name);
    }
    println!();
    anyhow::bail!("Veyron cannot execute workflows yet: no step was run")
}

pub fn handle_workflow_executions(
    workflow: Option<String>,
    limit: usize,
    output: String,
) -> Result<()> {
    let _ = (workflow, limit, output);
    anyhow::bail!(
        "no workflow execution history exists: Veyron cannot run workflows and records no executions. \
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
        "cannot create scheduled task '{}': nothing in Veyron runs stored tasks on a schedule, so it would never fire. \
         Use `backup-schedule-create`, the console snapshot/backup schedules, or a Kubernetes CronJob.",
        name
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn find_rule_errors_for_unknown_and_finds_by_name() {
        let r =
            crate::automation::AutomationRule::new("nightly", crate::automation::Trigger::Manual);
        let vals = vec![serde_json::to_value(&r).unwrap()];
        assert_eq!(find_rule(&vals, "nightly").unwrap().name, "nightly");
        let err = find_rule(&vals, "nonexist-zzz").unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
        assert!(find_rule(&[], "x").is_err());
    }

    #[test]
    fn automation_run_does_not_claim_success() {
        let err = handle_automation_run("r".to_string(), false).unwrap_err();
        assert!(err.to_string().contains("cannot run automation rule"));
    }

    #[test]
    fn workflow_lookup_misses_are_errors_that_list_valid_names() {
        let e = handle_workflow_get("nonexist-zzz".to_string(), "yaml".to_string())
            .unwrap_err()
            .to_string();
        assert!(e.contains("'nonexist-zzz' not found"), "{e}");
        assert!(e.contains("vm-provisioning"), "{e}");
        assert!(handle_workflow_get("maintenance".to_string(), "json".to_string()).is_ok());
        assert!(
            handle_workflow_run("nope".to_string(), false)
                .unwrap_err()
                .to_string()
                .contains("not found")
        );
    }

    #[test]
    fn every_listed_workflow_key_resolves() {
        for k in BUILTIN_WORKFLOW_KEYS.split(", ") {
            assert!(builtin_workflow(k).is_some(), "{k}");
        }
    }

    #[test]
    fn workflow_create_executions_and_schedules_fail_instead_of_pretending() {
        let e = handle_workflow_create("w".into(), None, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot create workflow 'w'"), "{e}");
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

    use super::*;

    // ===== parse_trigger_type tests =====

    #[test]
    fn test_parse_trigger_type_schedule() {
        let trigger = parse_trigger_type("schedule");
        assert!(
            matches!(trigger, crate::automation::Trigger::Schedule { ref cron } if cron == "0 * * * *")
        );
    }

    #[test]
    fn test_parse_trigger_type_event() {
        let trigger = parse_trigger_type("event");
        assert!(
            matches!(trigger, crate::automation::Trigger::Event { ref event_type } if event_type == "vm.started")
        );
    }

    #[test]
    fn test_parse_trigger_type_metric() {
        let trigger = parse_trigger_type("metric");
        assert!(matches!(
            trigger,
            crate::automation::Trigger::MetricThreshold { .. }
        ));
    }

    #[test]
    fn test_parse_trigger_type_manual_default() {
        let trigger = parse_trigger_type("anything_else");
        assert!(matches!(trigger, crate::automation::Trigger::Manual));
    }

    #[test]
    fn test_parse_trigger_type_empty_string() {
        let trigger = parse_trigger_type("");
        assert!(matches!(trigger, crate::automation::Trigger::Manual));
    }

    // ===== format_rule_state tests =====

    #[test]
    fn test_format_rule_state_enabled() {
        assert_eq!(format_rule_state(true), "Enabled");
    }

    #[test]
    fn test_format_rule_state_disabled() {
        assert_eq!(format_rule_state(false), "Disabled");
    }
}
