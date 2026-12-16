// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Helpers for automation rules and workflows. The commands themselves are in `state_cli.rs`;
//! the records live in the cluster (`api/state_records.rs`), not in a file on this host.

use crate::automation::Trigger;
use anyhow::Result;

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

/// The workflows Veyron ships. They are fixed templates in the binary, not stored or user-defined.
pub(crate) fn builtin_workflow(key: &str) -> Option<crate::automation::workflows::Workflow> {
    use crate::automation::workflows::WorkflowTemplates;

    match key {
        "vm-provisioning" | "vm_provisioning" => Some(WorkflowTemplates::vm_provisioning()),
        "disaster-recovery" | "disaster_recovery" => Some(WorkflowTemplates::disaster_recovery()),
        "maintenance" => Some(WorkflowTemplates::maintenance()),
        _ => None,
    }
}

pub(crate) const BUILTIN_WORKFLOW_KEYS: &str = "vm-provisioning, disaster-recovery, maintenance";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_workflow_key_resolves() {
        for k in BUILTIN_WORKFLOW_KEYS.split(", ") {
            assert!(builtin_workflow(k).is_some(), "{k}");
        }
        assert!(builtin_workflow("nope").is_none());
    }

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
}
