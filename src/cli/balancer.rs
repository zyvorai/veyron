// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron balancer-*`: the DRS-style balancer (suggest first, optional automation).

use clap::Subcommand;

const HELP: &str = "\
The balancer compares node load (Machine vCPUs and memory against node allocatable, CPU from
Prometheus when VEYRON_PROMETHEUS_URL is set) and suggests moves that even it out without
overloading the target. Machines with passthrough devices, node-local storage, a node pin, a
lease or a protected label are never suggested. On one node there is nothing to balance.
Logic verified with fixtures, not on a multi-node cluster.
Settings are stored in the cluster (ConfigMap veyron-balancer in veyron-system); pass
--namespace veyron-system (where veyron-api runs).";

#[derive(Subcommand, Debug, Clone)]
pub enum BalancerCommands {
    /// Per-node load, imbalance score, mode and recent moves
    #[command(after_help = HELP)]
    BalancerStatus {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },

    /// Ranked Machine moves with reason, expected gain and safety verdict
    BalancerSuggest {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },

    /// Apply one suggestion (dry run unless --execute --yes)
    BalancerApply {
        /// Suggestion id from balancer-suggest
        id: String,
        /// Really start the migration (default: show what would happen)
        #[arg(long)]
        execute: bool,
        /// Confirm the move shown by the dry run
        #[arg(long)]
        yes: bool,
    },

    /// Show or change balancer settings (admin)
    BalancerSettings {
        /// off, suggest or auto
        #[arg(long)]
        mode: Option<String>,
        /// Imbalance score (std dev of node load, percentage points) that triggers suggestions
        #[arg(long)]
        threshold: Option<f64>,
        /// Minutes between automatic moves
        #[arg(long)]
        cooldown_minutes: Option<u32>,
        /// Most automatic moves in one hour
        #[arg(long)]
        max_moves_per_hour: Option<u32>,
        /// Namespaces never touched (comma-separated; replaces the list)
        #[arg(long, value_delimiter = ',')]
        exclude_namespaces: Option<Vec<String>>,
        /// Labels that keep a Machine in place, key or key=value (comma-separated; replaces the list)
        #[arg(long, value_delimiter = ',')]
        exclude_labels: Option<Vec<String>>,
        /// Clear the stop after a failed automatic move
        #[arg(long)]
        resume: bool,
    },
}
