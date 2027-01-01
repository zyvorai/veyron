// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron failover-check` and `veyron protection-report`: read-only fleet reports.

use clap::Subcommand;

#[derive(Subcommand, Debug, Clone)]
pub enum FailoverCommands {
    /// Lose-a-node what-if: could every running machine restart on another node?
    #[command(after_help = "\
Per node: which running machines would restart elsewhere and which would not, with the reason
(no other node, pinned, device claims, node selector, architecture, taint, local storage, CPU,
memory). Reads Nodes, Machines and PersistentVolumes; changes nothing. On one node the answer is
'nothing can restart'. Affinity and device availability on other nodes are not evaluated.
Logic verified with fixtures, not on a multi-node cluster.

EXAMPLES:
  veyron failover-check
  veyron failover-check --node worker-2 -o json")]
    FailoverCheck {
        /// Only this node
        #[arg(long)]
        node: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Is each machine protected? Backup age, schedule, snapshot and self-healing, with reasons
    #[command(after_help = "\
Rating per machine: protected (a successful backup within --max-age-hours and an active
schedule), at-risk, unprotected (no backup, snapshot or active schedule), or unknown when the
source could not be read. Uses --namespace (use --namespace all for every namespace).

EXAMPLES:
  veyron --namespace all protection-report
  veyron --namespace all protection-report -o csv > protection.csv")]
    ProtectionReport {
        /// A backup older than this many hours counts as stale
        #[arg(long, default_value_t = 48.0)]
        max_age_hours: f64,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json", "csv"])]
        output: String,
    },
}
