// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron timeline-*`: read the Time Machine recording (what the cluster looked like, and what
//! changed). Reads the recording from the ConfigMaps in the namespace veyron-api runs in
//! (`--namespace`); changes nothing.

use clap::Subcommand;

const HELP: &str = "\
The recorder inside veyron-api stores a compact frame of the fleet every 5 minutes (machine phase,
node, size, conditions, restarts, health score; node Ready state; events) for 7 days. Times are
RFC 3339, unix seconds, 'now', or a span back from now such as 90m, 2h, 1d. A stretch with no
frames is shown as a gap and is never filled in. Numbers over time (CPU, memory) are not recorded;
use the Prometheus-backed pages for those.

EXAMPLES:
  veyron --namespace veyron-system timeline-diff --from 2h --to now
  veyron --namespace veyron-system timeline-at 2026-12-20T03:10:00Z
  veyron --namespace veyron-system timeline-machine web-1 --from 1d";

#[derive(Subcommand, Debug, Clone)]
pub enum TimelineCommands {
    /// What changed between two moments: machines created, deleted, restarted, moved, resized; node changes
    #[command(after_help = HELP)]
    TimelineDiff {
        /// Start
        #[arg(long, default_value = "1h")]
        from: String,
        /// End
        #[arg(long, default_value = "now")]
        to: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// The fleet as it was at a moment
    #[command(after_help = HELP)]
    TimelineAt {
        /// The moment: RFC 3339, unix seconds, or a span back from now (2h)
        time: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// One machine's recorded history: phase, node, size, restarts, health, events
    #[command(after_help = HELP)]
    TimelineMachine {
        /// Machine name, or NAMESPACE/NAME when the name is in more than one namespace
        name: String,
        /// Start
        #[arg(long, default_value = "7d")]
        from: String,
        /// End
        #[arg(long, default_value = "now")]
        to: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
