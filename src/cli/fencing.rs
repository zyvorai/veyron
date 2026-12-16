// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron fence-status|fence-plan|fence-apply|unfence`: manual node fencing with a restart-priority
//! order. Operator-driven, never automatic.

use clap::Subcommand;

const FENCE_HELP: &str = "\
Not verified on hardware: tested against a fake cluster only (the demo cluster has one node, and
fencing it is refused: there is no other node to restart onto).

Fencing is for a node that is dead or cut off. Veyron cannot see whether it is powered off, so you
must switch it off (power, BMC, cloud console) and say so with --node-is-powered-off. Otherwise a
machine that is still running there would be started a second time on another node (split-brain).

Flow: fence-plan NODE (dry run, prints the ordered restart plan and its hash) -> fence-apply NODE
--plan-hash H --confirm 'FENCE NODE' --node-is-powered-off. The fence is stored in the cluster (a
ConfigMap in --namespace, which must be the namespace veyron-api runs in, usually veyron-system) and
advanced by veyron-api, so it survives restarts. Machines restart lowest veyron.io/restart-priority
first (default 100); protected machines (veyron.io/protected=true) last. unfence NODE --confirm
'UNFENCE NODE' clears the mark and uncordons.

EXAMPLES:
  veyron --namespace veyron-system fence-status
  veyron --namespace veyron-system fence-plan worker-3
  veyron --namespace veyron-system fence-apply worker-3 --plan-hash <hash> --confirm 'FENCE worker-3' --node-is-powered-off
  veyron --namespace veyron-system unfence worker-3 --confirm 'UNFENCE worker-3'";

#[derive(Subcommand, Debug, Clone)]
pub enum FencingCommands {
    /// Per node: Ready condition, how long NotReady, machines with priority and whether they could restart elsewhere
    #[command(after_help = FENCE_HELP)]
    FenceStatus {
        /// Show one fence record (steps and log) for this node instead of the overview
        node: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Dry run: the ordered restart plan for a dead node and its plan hash (nothing changes)
    #[command(after_help = FENCE_HELP)]
    FencePlan {
        node: String,
        /// Leave machines labelled veyron.io/protected=true out instead of restarting them last
        #[arg(long)]
        exclude_protected: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Fence a node: cordon it, mark it, and restart its machines elsewhere in priority order
    #[command(after_help = FENCE_HELP)]
    FenceApply {
        node: String,
        /// The plan_hash fence-plan printed
        #[arg(long)]
        plan_hash: String,
        /// Type the confirmation exactly: FENCE <node>
        #[arg(long)]
        confirm: String,
        /// Your statement that the node is powered off. Veyron cannot check it.
        #[arg(long)]
        node_is_powered_off: bool,
        /// Same choice as in the dry run (it is part of the plan hash)
        #[arg(long)]
        exclude_protected: bool,
        /// Why, for the record (ticket number, how power was cut)
        #[arg(long)]
        reason: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Clear the fence mark and uncordon the node
    #[command(after_help = FENCE_HELP)]
    Unfence {
        node: String,
        /// Type the confirmation exactly: UNFENCE <node>
        #[arg(long)]
        confirm: String,
    },
}
