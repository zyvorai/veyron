// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron lease-*` and `veyron machine-health`: machine leases and the health score.

use clap::Subcommand;

const LEASE_HELP: &str = "\
A lease ends a machine's time: when it passes, veyron-api stops the machine (or, only if the operator
turned it on with VEYRON_LEASE_ALLOW_DELETE=true and the lease asks for it, deletes it). It is two
annotations on the Machine: veyron.io/expires-at (RFC 3339) and veyron.io/lease-action (stop or delete).
Machines labelled veyron.io/protected, and namespaces in VEYRON_LEASE_SKIP_NAMESPACES, are never touched.
Needs veyron-api running: the stop happens within about a minute of the expiry.

EXAMPLES:
  veyron --namespace dev lease-set demo --hours 8
  veyron --namespace dev lease-extend demo --hours 4
  veyron --namespace dev lease-show demo
  veyron --namespace dev lease-clear demo";

#[derive(Subcommand, Debug, Clone)]
pub enum LeaseCommands {
    /// Give a machine a lease: it is stopped (or deleted) when the time runs out
    #[command(after_help = LEASE_HELP)]
    LeaseSet {
        /// Machine name
        name: String,
        /// Hours from now
        #[arg(long, conflicts_with_all = ["minutes", "until"])]
        hours: Option<f64>,
        /// Minutes from now
        #[arg(long, conflicts_with = "until")]
        minutes: Option<i64>,
        /// An RFC 3339 time, e.g. 2026-12-20T18:00:00Z
        #[arg(long)]
        until: Option<String>,
        /// What happens at the end: stop (default) or delete
        #[arg(long, default_value = "stop", value_parser = ["stop", "delete"])]
        action: String,
        /// Needed with --action delete: the machine and its disk are deleted at the end
        #[arg(long)]
        allow_delete: bool,
    },

    /// Show the leases in the namespace (or one machine's)
    LeaseShow {
        /// Machine name; omit to list every lease
        name: Option<String>,
        /// Look in every namespace
        #[arg(short = 'A', long)]
        all_namespaces: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Make a machine's lease longer
    LeaseExtend {
        /// Machine name
        name: String,
        /// Hours to add
        #[arg(long, conflicts_with = "minutes")]
        hours: Option<f64>,
        /// Minutes to add
        #[arg(long)]
        minutes: Option<i64>,
    },

    /// Remove a machine's lease: it stays as it is
    LeaseClear {
        /// Machine name
        name: String,
    },

    /// Health score 0 to 100 per machine, with the reasons and what to try (it never repairs anything)
    #[command(
        after_help = "Examples:\n  veyron machine-health\n  veyron machine-health web-1\n  veyron machine-health -A --below 80\n  The score comes from phase, conditions, FluxVM control, a failed restart, the guest agent,\n  restarts, snapshot age and warning events in the last hour. Repairs are suggestions to run yourself."
    )]
    MachineHealth {
        /// Machine name; omit for every machine in the namespace
        name: Option<String>,
        /// Look in every namespace
        #[arg(short = 'A', long)]
        all_namespaces: bool,
        /// Only machines scoring below this
        #[arg(long)]
        below: Option<i32>,
        /// Show every reason and suggested repair (always shown for one machine)
        #[arg(long)]
        explain: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
