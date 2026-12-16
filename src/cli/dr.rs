// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron dr-*`: disaster recovery plans, readiness, restore tests and runbooks.

use clap::Subcommand;

const DR_HELP: &str = "\
A DR plan is stored in the cluster (a ConfigMap) in --namespace, which must be the namespace
veyron-api runs in (VEYRON_NAMESPACE, usually veyron-system). Its machines are the ones in
--machine-namespace that carry every label of --selector, plus the ones named in --machines.

--tier NAME=m1,m2 adds a start-order tier (repeat it; tiers run in the order given).
--check NAME=text adds a plain post-check line to tier NAME (documented, never run).
--no-wait NAME drops the wait-for-ready step of tier NAME; --tier-timeout NAME=SECS sets how long it waits.

EXAMPLES:
  veyron --namespace veyron-system dr-plan-create web --machine-namespace prod --machines web-1,db-1 \\
      --rpo-minutes 1440 --rto-minutes 60 --tier db=db-1 --tier web=web-1 --check 'web=Open the home page'
  veyron --namespace veyron-system dr-readiness web
  veyron --namespace veyron-system dr-test web                          # shows what it would do
  veyron --namespace veyron-system dr-test web --apply --confirm web    # restores into throwaway copies
  veyron --namespace veyron-system dr-runbook web";

#[derive(Subcommand, Debug, Clone)]
pub enum DrCommands {
    /// List DR plans
    DrPlanList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Show a DR plan
    DrPlanShow {
        /// Plan name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create a DR plan: machines, RPO and RTO targets, start order
    #[command(after_help = DR_HELP)]
    DrPlanCreate(DrPlanArgs),

    /// Replace a DR plan's settings
    #[command(after_help = DR_HELP)]
    DrPlanUpdate(DrPlanArgs),

    /// Delete a DR plan and its recorded restore tests (machines and backups are not touched)
    DrPlanDelete {
        /// Plan name
        name: String,
        /// Skip the confirmation question
        #[arg(short, long)]
        yes: bool,
    },

    /// Is the plan ready? Per machine: backup age against the RPO, schedule, restore test, measured RTO
    DrReadiness {
        /// Plan name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Restore-test a plan into throwaway copies and measure the time to ready (dry run unless --apply)
    #[command(after_help = DR_HELP)]
    DrTest {
        /// Plan name
        name: String,
        /// Really do it (without this nothing is created)
        #[arg(long)]
        apply: bool,
        /// Type the plan name to confirm
        #[arg(long)]
        confirm: Option<String>,
        /// Test only these machines of the plan, comma-separated
        #[arg(long, value_delimiter = ',')]
        machines: Vec<String>,
        /// How long to wait for each step, in seconds (1 to 7200)
        #[arg(long)]
        timeout_seconds: Option<u64>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// The recorded restore tests of a plan, newest first
    DrRuns {
        /// Plan name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// The failover and failback checklists generated from the plan (plan-only: nothing is executed)
    DrRunbook {
        /// Plan name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}

#[derive(clap::Args, Debug, Clone)]
pub struct DrPlanArgs {
    /// Plan name (lowercase letters, digits, '-', at most 40 characters)
    pub name: String,
    /// Namespace the machines are in
    #[arg(long)]
    pub machine_namespace: String,
    /// Members: machines with all of these labels, e.g. tier=web,env=prod
    #[arg(long, default_value = "")]
    pub selector: String,
    /// Members: machines with these names, comma-separated
    #[arg(long, value_delimiter = ',')]
    pub machines: Vec<String>,
    /// Most data you accept losing, in minutes (the backup must be newer than this)
    #[arg(long)]
    pub rpo_minutes: u64,
    /// Longest you accept being down, in minutes
    #[arg(long)]
    pub rto_minutes: u64,
    /// A restore test older than this many days no longer counts (default 30)
    #[arg(long)]
    pub restore_test_days: Option<u32>,
    /// Name of the backup schedule that must cover every machine (optional)
    #[arg(long)]
    pub backup_schedule: Option<String>,
    /// A start-order tier, NAME=machine,machine (repeat; tiers run in the order given)
    #[arg(long = "tier")]
    pub tiers: Vec<String>,
    /// A post-check line for a tier, NAME=text (repeat)
    #[arg(long = "check")]
    pub checks: Vec<String>,
    /// Tiers that do not wait for ready before the next one
    #[arg(long = "no-wait")]
    pub no_wait: Vec<String>,
    /// How long a tier waits for ready, NAME=SECONDS (repeat; default 600)
    #[arg(long = "tier-timeout")]
    pub tier_timeouts: Vec<String>,
    /// What the plan is for
    #[arg(long, default_value = "")]
    pub description: String,
}
