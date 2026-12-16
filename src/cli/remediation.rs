// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron remediation-status|remediation-rules|remediation-dryrun|remediation-enable|remediation-kill`:
//! the closed-loop remediation engine. Off until an Admin enables it.

use clap::Subcommand;

const REMEDIATION_HELP: &str = "\
Mock-only: tested against a fake cluster and a fake clock. Not verified on hardware.

The engine turns a standing signal (health score below X, a phase, an alert, for N minutes) into one
allow-listed action: restart, start, repair (the guided-repair step), scale (an existing autoscaler
policy) or notify. It never deletes, fences or migrates. It is OFF by default; remediation-enable
turns it on in dry-run (records \"would do\" only) or live. remediation-kill switches it off at once.
Protected machines (veyron.io/protected=true or veyron.io/remediation=off) and protected namespaces are
never touched. Every decision is a SOC audit event and a line in the history.

State lives in ConfigMaps in --namespace (the namespace veyron-api runs in, usually veyron-system) and
the engine runs inside veyron-api (leader only), so these commands change what the API does.

EXAMPLES:
  veyron --namespace veyron-system remediation-status
  veyron --namespace veyron-system remediation-rules --apply rule.yaml
  veyron --namespace veyron-system remediation-rules --enable restart-sick
  veyron --namespace veyron-system remediation-dryrun
  veyron --namespace veyron-system remediation-enable --mode dry-run
  veyron --namespace veyron-system remediation-enable --mode live --confirm 'ENABLE REMEDIATION'
  veyron --namespace veyron-system remediation-kill --reason 'maintenance'";

#[derive(Subcommand, Debug, Clone)]
pub enum RemediationCommands {
    /// Engine state (off, dry-run, live, tripped), limits, rules and the latest decisions
    #[command(after_help = REMEDIATION_HELP)]
    RemediationStatus {
        /// How many recent decisions to show
        #[arg(long, default_value_t = 15)]
        decisions: usize,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// List rules, show one, or change them (apply a file, enable, disable, delete)
    #[command(after_help = REMEDIATION_HELP)]
    RemediationRules {
        /// Show this rule
        name: Option<String>,
        /// Create or replace a rule from a YAML or JSON file
        #[arg(long, value_name = "FILE")]
        apply: Option<String>,
        /// Enable a rule
        #[arg(long, value_name = "NAME")]
        enable: Option<String>,
        /// Disable a rule
        #[arg(long, value_name = "NAME")]
        disable: Option<String>,
        /// Delete a rule
        #[arg(long, value_name = "NAME")]
        delete: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// What would the engine do right now? Changes nothing, whatever state the engine is in
    #[command(after_help = REMEDIATION_HELP)]
    RemediationDryrun {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Turn the engine on in dry-run or live mode (also clears a tripped breaker)
    #[command(after_help = REMEDIATION_HELP)]
    RemediationEnable {
        /// dry-run records what it would do; live acts
        #[arg(long, default_value = "dry-run", value_parser = ["dry-run", "live"])]
        mode: String,
        /// Live mode needs: ENABLE REMEDIATION
        #[arg(long)]
        confirm: Option<String>,
    },

    /// KILL SWITCH: switch the engine off now
    #[command(after_help = REMEDIATION_HELP)]
    RemediationKill {
        /// Why, for the record
        #[arg(long, default_value = "")]
        reason: String,
    },
}
