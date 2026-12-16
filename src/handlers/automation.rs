// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::automation::{AutomationRule, Trigger};
use crate::tui::colors::cli as color;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct AutomationStore {
    rules: Vec<serde_json::Value>,
}

impl AutomationStore {
    fn path() -> Result<PathBuf> {
        Ok(crate::utils::data_dir()?.join("automation_rules.json"))
    }

    fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    /// A missing file is an empty store. An unreadable or corrupt file is an
    /// error, so a later save cannot overwrite data we failed to read.
    fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_str(&content)
            .with_context(|| format!("{} is not valid automation JSON", path.display()))
    }

    fn save(&self) -> Result<PathBuf> {
        let path = Self::path()?;
        self.save_to(&path)?;
        Ok(path)
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        crate::utils::atomic_write(path, self)
            .with_context(|| format!("failed to save {}", path.display()))
    }

    fn rules(&self) -> Vec<AutomationRule> {
        self.rules
            .iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect()
    }
}

/// Parse a trigger. `schedule` needs `--cron` and `event` needs `--event-type`;
/// unknown values are rejected instead of silently becoming Manual.
pub(crate) fn parse_trigger_type(
    trigger: &str,
    cron: Option<&str>,
    event_type: Option<&str>,
) -> Result<Trigger> {
    if cron.is_some() && trigger != "schedule" {
        anyhow::bail!("--cron only applies to --trigger schedule");
    }
    if event_type.is_some() && trigger != "event" {
        anyhow::bail!("--event-type only applies to --trigger event");
    }
    match trigger {
        "manual" => Ok(Trigger::Manual),
        "schedule" => {
            let expr = cron
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("--trigger schedule requires --cron \"<min hour dom mon dow>\"")
                })?;
            if expr.split_whitespace().count() != 5 {
                anyhow::bail!(
                    "invalid --cron '{}': expected 5 fields (min hour dom mon dow)",
                    expr
                );
            }
            Ok(Trigger::Schedule {
                cron: expr.to_string(),
            })
        }
        "event" => {
            let ev = event_type
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| anyhow::anyhow!("--trigger event requires --event-type <type>"))?;
            Ok(Trigger::Event {
                event_type: ev.to_string(),
            })
        }
        "metric" => anyhow::bail!(
            "trigger 'metric' is not implemented (it needs a metric, threshold and operator); use manual, schedule or event"
        ),
        other => anyhow::bail!(
            "unknown trigger '{}': expected manual, schedule or event",
            other
        ),
    }
}

/// Format a rule's enabled/disabled state for display.
#[cfg(test)]
pub(crate) fn format_rule_state(enabled: bool) -> &'static str {
    if enabled { "Enabled" } else { "Disabled" }
}

/// Said by every command that reads or writes the automation rule file.
const LOCAL_NOTE: &str =
    "Note: automation rules are local to this CLI host: not visible to the console or API.";

pub fn handle_automation_list(enabled_only: bool, output: String) -> Result<()> {
    eprintln!("{LOCAL_NOTE}");
    // Keep stdout parseable under json/yaml: the heading goes to stderr.
    if output == "json" || output == "yaml" {
        eprintln!("{}", color::header("Automation Rules"));
    } else {
        println!("{}", color::header("Automation Rules"));
        println!();
    }

    let store = AutomationStore::load()?;
    let rules = store.rules();
    let filtered: Vec<_> = rules
        .iter()
        .filter(|r| !enabled_only || r.enabled)
        .collect();

    if output == "json" {
        println!("{}", serde_json::to_string_pretty(&filtered)?);
    } else if output == "yaml" {
        print!("{}", serde_yml::to_string(&filtered)?);
    } else if filtered.is_empty() {
        println!("  {}", color::muted("No automation rules found"));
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

/// Adds a rule to the store, rejecting duplicate names.
fn add_rule(
    store: &mut AutomationStore,
    name: &str,
    description: Option<String>,
    trigger: Trigger,
    enable: bool,
) -> Result<AutomationRule> {
    if store.rules().iter().any(|r| r.name == name) {
        anyhow::bail!("automation rule '{}' already exists", name);
    }
    let mut rule = AutomationRule::new(name, trigger);
    if let Some(desc) = description {
        rule = rule.with_description(desc);
    }
    if !enable {
        rule = rule.disable();
    }
    store.rules.push(serde_json::to_value(&rule)?);
    Ok(rule)
}

pub fn handle_automation_create(
    name: String,
    description: Option<String>,
    trigger: String,
    cron: Option<String>,
    event_type: Option<String>,
    enable: bool,
) -> Result<()> {
    let trigger_type = parse_trigger_type(&trigger, cron.as_deref(), event_type.as_deref())?;
    let mut store = AutomationStore::load()?;
    let rule = add_rule(&mut store, &name, description, trigger_type, enable)?;
    let path = store.save()?;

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
        color::success(&format!(
            "Automation rule saved to {} (local to this CLI host, not visible to the console or API; nothing executes it yet)",
            path.display()
        ))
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
    eprintln!("{LOCAL_NOTE}");
    let store = AutomationStore::load()?;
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

pub fn handle_automation_run(rule: String) -> Result<()> {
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

pub fn handle_workflow_run(workflow: String) -> Result<()> {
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
        let err = handle_automation_run("r".to_string()).unwrap_err();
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
            handle_workflow_run("nope".to_string())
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

    #[test]
    fn trigger_parsing_validates() {
        assert_eq!(
            parse_trigger_type("manual", None, None).unwrap(),
            Trigger::Manual
        );
        assert_eq!(
            parse_trigger_type("schedule", Some("0 3 * * *"), None).unwrap(),
            Trigger::Schedule {
                cron: "0 3 * * *".into()
            }
        );
        assert_eq!(
            parse_trigger_type("event", None, Some("vm.stopped")).unwrap(),
            Trigger::Event {
                event_type: "vm.stopped".into()
            }
        );
        for bad in [
            parse_trigger_type("cron", None, None),
            parse_trigger_type("", None, None),
            parse_trigger_type("metric", None, None),
            parse_trigger_type("schedule", None, None),
            parse_trigger_type("schedule", Some("* *"), None),
            parse_trigger_type("manual", Some("0 * * * *"), None),
            parse_trigger_type("event", None, None),
            parse_trigger_type("manual", None, Some("x")),
        ] {
            assert!(bad.is_err());
        }
    }

    #[test]
    fn rules_reject_duplicates_and_roundtrip_through_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        let mut s = AutomationStore::load_from(&path).unwrap();
        add_rule(&mut s, "r1", Some("d".into()), Trigger::Manual, false).unwrap();
        assert!(add_rule(&mut s, "r1", None, Trigger::Manual, true).is_err());
        s.save_to(&path).unwrap();
        let rules = AutomationStore::load_from(&path).unwrap().rules();
        assert_eq!(rules.len(), 1);
        assert!(!rules[0].enabled);
        assert_eq!(rules[0].description, "d");
    }

    #[test]
    fn save_error_is_propagated_and_corrupt_file_is_not_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        // Parent is a file, so the write must fail.
        assert!(
            AutomationStore::default()
                .save_to(&blocker.join("s.json"))
                .is_err()
        );
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        assert!(AutomationStore::load_from(&bad).is_err());
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{not json");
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
