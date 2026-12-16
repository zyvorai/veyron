// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron patch-status`, `patch-check`, `patch-plan`, `upgrade-check`.

use clap::Subcommand;

const PATCH_HELP: &str = "\
The Patch Center is plan-only: it reads what is pending in the guests and writes a plan; it never applies
patches. The last read of each guest is kept in a ConfigMap in --namespace, which must be the namespace
veyron-api runs in (VEYRON_NAMESPACE, usually veyron-system). Not verified on hardware.

EXAMPLES:
  veyron --namespace veyron-system patch-status --machine-namespace prod
  veyron --namespace veyron-system patch-check prod/web-1          # read-only guest read
  veyron --namespace veyron-system patch-plan --machine-namespace prod --security-only --window 'sat 02:00 120'
  veyron --namespace veyron-system upgrade-check --component k3s --target v1.32.1+k3s1";

#[derive(Subcommand, Debug, Clone)]
pub enum PatchCommands {
    /// What is patchable: per machine, why a machine is gated, and the last guest read (unknown when never read)
    #[command(after_help = PATCH_HELP)]
    PatchStatus {
        /// Only machines in this namespace (default: all)
        #[arg(long)]
        machine_namespace: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Read one guest's pending updates (read-only) and keep the result
    #[command(after_help = PATCH_HELP)]
    PatchCheck {
        /// The machine, written namespace/name
        machine: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Plan patching: waves, the rollback snapshot first, and a plan hash. Plan-only: nothing is applied
    #[command(after_help = PATCH_HELP)]
    PatchPlan {
        /// Only machines in this namespace (default: all)
        #[arg(long)]
        machine_namespace: Option<String>,
        /// Plan exactly these machines, written namespace/name, comma-separated
        #[arg(long, value_delimiter = ',')]
        machines: Vec<String>,
        /// Only machines with security updates
        #[arg(long)]
        security_only: bool,
        /// Machines patched at once within a wave (1 to 20, default 2)
        #[arg(long)]
        max_concurrency: Option<u32>,
        /// Maintenance window hint: 'DAYS START MINUTES [TZ]', e.g. 'sat,sun 02:00 120 UTC' (a hint, not enforced)
        #[arg(long)]
        window: Option<String>,
        /// Also plan machines that cannot be snapshotted first
        #[arg(long)]
        allow_without_snapshot: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Read-only checks before upgrading k3s, Kairon or Veyron, with a go / no-go answer
    #[command(after_help = PATCH_HELP)]
    UpgradeCheck {
        /// What is being upgraded
        #[arg(long, default_value = "k3s", value_parser = ["k3s", "kairon", "veyron"])]
        component: String,
        /// The version being upgraded to, e.g. v1.32.1+k3s1 (optional)
        #[arg(long)]
        target: Option<String>,
        /// A machine's newest successful backup must be younger than this many hours (default 24)
        #[arg(long)]
        backup_max_age_hours: Option<i64>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
