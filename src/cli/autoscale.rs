// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron autoscale-*`: VM autoscaler policies stored in the cluster.

use clap::Subcommand;

const AUTOSCALE_HELP: &str = "\
Policies live in the cluster (a ConfigMap each) in --namespace, which must be the namespace
veyron-api runs in (usually veyron-system). The worker in veyron-api evaluates them every
VEYRON_AUTOSCALER_INTERVAL_SECS (default 60).

TARGETS
  --machineset NAME   scale replicas between --min and --max
  --machine NAME      hot-add vCPUs and memory up to --max-cpus / --max-memory (never shrinks; the
                      Machine must have been created with maxCpu / maxMemory)

SIGNALS come from Prometheus (VEYRON_PROMETHEUS_URL on veyron-api and on this shell):
  --cpu-up 70 --cpu-down 20     percent of the vCPUs the Machines were given
  --memory-up 85 --memory-down 30
With no Prometheus the policy cannot act on signals and `autoscale-evaluate` says so.

SCHEDULE WINDOWS (MachineSet only, UTC), repeatable:
  --window \"name=business days=mon-fri start=08:00 end=18:00 min=4\"
  --window \"name=night start=22:00 end=06:00 max=0\"     (a ceiling switches replicas off)

MODES: dry-run (default) only records what it would do; enforce changes the cluster, writes an
audit event and notifies the channels.

EXAMPLES:
  veyron --namespace veyron-system autoscale-create web --machineset web --target-namespace default --min 2 --max 8 --cpu-up 70 --cpu-down 20
  veyron --namespace veyron-system autoscale-evaluate web
  veyron --namespace veyron-system autoscale-create db --machine db --max-cpus 8 --max-memory 32Gi --memory-up 85 --memory-down 30 --mode enforce";

#[derive(Subcommand, Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AutoscaleCommands {
    /// List VM autoscaler policies
    AutoscaleList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create an autoscaler policy for a MachineSet or a Machine (dry-run unless --mode enforce)
    #[command(after_help = AUTOSCALE_HELP)]
    AutoscaleCreate {
        /// Policy name (lowercase letters, digits, '-')
        name: String,
        /// MachineSet to scale
        #[arg(long, conflicts_with = "machine")]
        machineset: Option<String>,
        /// Machine to hot-resize
        #[arg(long)]
        machine: Option<String>,
        /// Namespace of the target
        #[arg(long, default_value = "default")]
        target_namespace: String,
        /// dry-run (default) or enforce
        #[arg(long, default_value = "dry-run", value_parser = ["dry-run", "enforce"])]
        mode: String,
        /// MachineSet: fewest replicas
        #[arg(long)]
        min: Option<u32>,
        /// MachineSet: most replicas
        #[arg(long)]
        max: Option<u32>,
        /// Machine: most vCPUs
        #[arg(long)]
        max_cpus: Option<u32>,
        /// Machine: most memory, e.g. 32Gi
        #[arg(long)]
        max_memory: Option<String>,
        /// Grow when CPU utilisation is above this percent
        #[arg(long, requires = "cpu_down")]
        cpu_up: Option<f64>,
        /// Shrink (MachineSet) when CPU utilisation is below this percent
        #[arg(long, requires = "cpu_up")]
        cpu_down: Option<f64>,
        /// Grow when memory utilisation is above this percent
        #[arg(long, requires = "memory_down")]
        memory_up: Option<f64>,
        /// Shrink (MachineSet) when memory utilisation is below this percent
        #[arg(long, requires = "memory_up")]
        memory_down: Option<f64>,
        /// Hours of Prometheus history to average over
        #[arg(long, default_value_t = 1)]
        window_hours: u32,
        /// Seconds to wait after a change before the next signal-driven one
        #[arg(long, default_value_t = 300)]
        cooldown: u64,
        /// Replicas (MachineSet) or vCPUs (Machine) per action
        #[arg(long, default_value_t = 1)]
        max_step: u32,
        /// Memory added per action on a Machine
        #[arg(long, default_value = "1Gi")]
        memory_step: String,
        /// Schedule window, repeatable (see below)
        #[arg(long = "window")]
        windows: Vec<String>,
    },

    /// Show one policy and its latest decisions
    AutoscaleShow {
        /// Policy name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Dry-run a policy now: the decision and the numbers it used (changes nothing)
    AutoscaleEvaluate {
        /// Policy name
        name: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Delete a policy and its history
    AutoscaleDelete {
        /// Policy name
        name: String,
        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Pause a policy (nothing is evaluated or recorded) or resume it
    AutoscalePause {
        /// Policy name
        name: String,
        /// Resume instead of pausing
        #[arg(long)]
        resume: bool,
    },

    /// Decision history: time, inputs, action and outcome
    AutoscaleHistory {
        /// Only this policy
        #[arg(long)]
        policy: Option<String>,
        /// Most entries to show
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
