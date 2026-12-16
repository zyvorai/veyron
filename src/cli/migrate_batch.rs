// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron migrate-batch-plan|run|status|abort`: batch live migration with a dry run, plan-hash
//! confirmation, a concurrency limit, abort and a rollback record.

use clap::{Args, Subcommand};

const BATCH_HELP: &str = "\
Not verified on hardware: tested against a fake cluster only (the demo cluster has one node).

Flow: migrate-batch-plan (dry run, nothing moves) -> review the verdicts -> migrate-batch-run
--plan-hash <hash>. If a Machine, its node or its eligibility changed in between, the run is
refused and the new plan is printed. The batch is stored in the cluster (a ConfigMap in --namespace,
which must be the namespace veyron-api runs in, usually veyron-system) and advanced by veyron-api,
so it survives restarts. migrate-batch-abort stops new migrations; running ones finish.

SELECT Machines with --machines ns/a,ns/b, or --labels k=v,... and/or --source-node N (--in-namespace
narrows the label/node selection). Strategies: live (default), auto, cold. Concurrency 1 to 5.

EXAMPLES:
  veyron --namespace veyron-system migrate-batch-plan --source-node node-a --target-node node-b
  veyron --namespace veyron-system migrate-batch-run --source-node node-a --target-node node-b --plan-hash <hash>
  veyron --namespace veyron-system migrate-batch-status mb-20260101120000-ab12cd";

#[derive(Args, Debug, Clone)]
pub struct BatchSelect {
    /// Machines to move, as namespace/name (comma-separated)
    #[arg(long, value_delimiter = ',')]
    pub machines: Vec<String>,
    /// Select Machines by label, key=value (comma-separated, all must match)
    #[arg(long, value_delimiter = ',')]
    pub labels: Vec<String>,
    /// Only Machines in this namespace (with --labels / --source-node)
    #[arg(long)]
    pub in_namespace: Option<String>,
    /// Select the Machines running on this node
    #[arg(long)]
    pub source_node: Option<String>,
    /// Send them all to this node (default: the node with the most free memory, per Machine)
    #[arg(long)]
    pub target_node: Option<String>,
    /// live (default), auto or cold
    #[arg(long, default_value = "live")]
    pub strategy: String,
    /// Migrations running at once, 1 to 5
    #[arg(long, default_value_t = 2)]
    pub concurrency: usize,
}

#[derive(Subcommand, Debug, Clone)]
pub enum MigrateBatchCommands {
    /// Dry run of a batch live migration: verdict per Machine and the plan hash (nothing moves)
    #[command(after_help = BATCH_HELP)]
    MigrateBatchPlan {
        #[command(flatten)]
        select: BatchSelect,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Start a batch live migration (needs the plan hash from migrate-batch-plan)
    #[command(after_help = BATCH_HELP)]
    MigrateBatchRun {
        #[command(flatten)]
        select: BatchSelect,
        /// The plan_hash the dry run printed
        #[arg(long)]
        plan_hash: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// List batches, or show one with per-Machine results and rollback records
    #[command(after_help = BATCH_HELP)]
    MigrateBatchStatus {
        /// Batch id (omit to list)
        id: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Stop starting new migrations in a batch; the ones already running finish
    #[command(after_help = BATCH_HELP)]
    MigrateBatchAbort {
        /// Batch id
        id: String,
    },
}
