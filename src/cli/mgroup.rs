// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron mgroup-*` and `veyron machine-compare`: machine groups (sets of Machines, not user groups).

use clap::Subcommand;

const MGROUP_HELP: &str = "\
A machine group is stored in the cluster (a ConfigMap) in --namespace, which must be the namespace
veyron-api runs in (VEYRON_NAMESPACE, usually veyron-system). Its members are the Machines in
--machine-namespace that carry every label of --selector, plus the ones named in --machines.

mgroup-run is a dry run unless --apply is given. stop, restart and delete also need --confirm <group name>.
Delete never touches a machine labelled veyron.io/protected=true.

EXAMPLES:
  veyron --namespace veyron-system mgroup-create web --machine-namespace prod --selector tier=web
  veyron --namespace veyron-system mgroup-run web restart              # shows what would happen
  veyron --namespace veyron-system mgroup-run web restart --apply --confirm web";

#[derive(Subcommand, Debug, Clone)]
pub enum MgroupCommands {
    /// List machine groups
    MgroupList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Show a machine group and the machines in it now
    MgroupShow {
        /// Group name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create a machine group (a label selector and/or machine names)
    #[command(after_help = MGROUP_HELP)]
    MgroupCreate {
        /// Group name (lowercase letters, digits, '-')
        name: String,
        /// Namespace the machines are in
        #[arg(long)]
        machine_namespace: String,
        /// Members: machines with all of these labels, e.g. tier=web,env=prod
        #[arg(long, default_value = "")]
        selector: String,
        /// Members: machines with these names, comma-separated
        #[arg(long, value_delimiter = ',')]
        machines: Vec<String>,
        /// How many machines an action runs on at once (1 to 16)
        #[arg(long)]
        concurrency: Option<usize>,
        /// What the group is for
        #[arg(long, default_value = "")]
        description: String,
    },

    /// Replace a machine group's members and settings
    MgroupUpdate {
        /// Group name
        name: String,
        /// Namespace the machines are in
        #[arg(long)]
        machine_namespace: String,
        /// Members: machines with all of these labels
        #[arg(long, default_value = "")]
        selector: String,
        /// Members: machines with these names, comma-separated
        #[arg(long, value_delimiter = ',')]
        machines: Vec<String>,
        /// How many machines an action runs on at once (1 to 16)
        #[arg(long)]
        concurrency: Option<usize>,
        /// What the group is for
        #[arg(long, default_value = "")]
        description: String,
    },

    /// Delete a machine group (its machines are not touched)
    MgroupDelete {
        /// Group name
        name: String,
        /// Skip the confirmation question
        #[arg(short, long)]
        yes: bool,
    },

    /// Start, stop, restart, snapshot or delete every machine in a group (dry run unless --apply)
    #[command(after_help = MGROUP_HELP)]
    MgroupRun {
        /// Group name
        name: String,
        /// start, stop, restart, snapshot or delete
        #[arg(value_parser = ["start", "stop", "restart", "snapshot", "delete"])]
        action: String,
        /// Really do it (without this nothing changes)
        #[arg(long)]
        apply: bool,
        /// Type the group name to confirm stop, restart and delete
        #[arg(long)]
        confirm: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Compare two to four machines side by side (status, size, disks, networks, labels, conditions)
    #[command(
        after_help = "Examples:\n  veyron --namespace prod machine-compare web-1 web-2\n  veyron machine-compare prod/web-1 dev/web-1 -o json"
    )]
    MachineCompare {
        /// Machines: name, or namespace/name (2 to 4)
        #[arg(required = true, num_args = 2..=4)]
        machines: Vec<String>,
        /// Show only the rows that differ
        #[arg(long)]
        diff_only: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
