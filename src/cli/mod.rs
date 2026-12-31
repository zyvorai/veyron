// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

pub mod autoscale;
pub mod balancer;
pub mod change;
pub mod compliance_fw;
pub mod content_library;
pub mod discovery;
pub mod dr;
pub mod failover;
pub mod fencing;
pub mod lease;
pub mod mgroup;
pub mod migrate_batch;
pub mod notify;
pub mod patch;
pub mod remediation;
pub mod restore_guide;
pub mod sla;
pub mod state_backup;
pub mod timeline;

/// `-o` for list commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ListFormat {
    Table,
    Json,
    Yaml,
}

/// `-o` for commands that show one record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum RecordFormat {
    Yaml,
    Json,
}

/// Parses the command line like `Cli::parse`, except that `tenants-create` only sees a
/// `--namespace` that was typed: the global flag's default and `VEYRON_NAMESPACE` reach the
/// subcommand's own field of the same name, which refuses any value.
pub fn parse_args<I, T>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let matches = Cli::command().try_get_matches_from(args)?;
    let mut cli = Cli::from_arg_matches(&matches)?;
    if let Commands::TenantsCreate { namespace, .. } = &mut *cli.command
        && let Some((_, sub)) = matches.subcommand()
        && sub.value_source("namespace") != Some(ValueSource::CommandLine)
    {
        *namespace = None;
    }
    Ok(cli)
}

#[derive(Parser, Debug)]
#[command(name = "veyron", alias = "veyron")]
#[command(about = "Veyron — Kubernetes-native VM command center (Kairon)")]
#[command(long_about = "\
Veyron — Kubernetes-native VM command center.

Forge, operate, secure, and observe Kairon virtual machines (Machines) on Kubernetes from one CLI.

Quick start:
  veyron doctor                     Check cluster connectivity and the Kairon Machine CRD
  veyron create my-vm -t ubuntu     Create a VM from a template
  veyron ls                         List all VMs
  veyron status my-vm               Show VM status and resources
  veyron tui                        Launch interactive terminal UI

  veyron commands                   List all commands grouped by category
  veyron <command> --help           Detailed help for any command

Configuration:
  veyron config-init                Create default config file
  veyron completions bash           Generate shell completions

Environment variables:
  KUBECONFIG                         Path to kubeconfig file
  VEYRON_NAMESPACE                   Default namespace (same as --namespace)
  VEYRON_CONFIG                      Path to config file (same as --config)
  KAIRON_NODE_CONSOLE_TOKEN          Token for logs, snapshots and backups (`veyron doctor` checks it)
  NO_COLOR                           Disable colored output")]
#[command(version)]
pub struct Cli {
    /// Kubernetes namespace (works before or after the command: `veyron ls --namespace dev`)
    #[arg(
        long,
        global = true,
        default_value = "default",
        env = "VEYRON_NAMESPACE"
    )]
    pub namespace: String,

    /// Path to kubeconfig file (works before or after the command). The command fails if it
    /// cannot be read. Without it, $KUBECONFIG, ~/.kube/config or in-cluster credentials are used
    // No `env = "KUBECONFIG"`: the flag must stay distinct from the variable, which may be a list.
    #[arg(long, global = true)]
    pub kubeconfig: Option<String>,

    /// Path to config file (default: ~/.config/veyron/config.toml; works before or after the command)
    #[arg(long, global = true, env = "VEYRON_CONFIG")]
    pub config: Option<String>,

    /// Enable verbose logging
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Disable colored output (also respects NO_COLOR env var)
    #[arg(long, global = true)]
    pub no_color: bool,

    #[command(subcommand)]
    pub command: Box<Commands>,
}

/// `run-strategy` value. Halted and Manual power the VM off; Always and RerunOnFailure power it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum RunStrategyArg {
    Always,
    Manual,
    Halted,
    #[value(name = "RerunOnFailure")]
    RerunOnFailure,
}

impl RunStrategyArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "Always",
            Self::Manual => "Manual",
            Self::Halted => "Halted",
            Self::RerunOnFailure => "RerunOnFailure",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum CatalogAction {
    /// Export built-in templates and profiles to operator/config/catalog YAML
    Export {
        /// Output directory
        #[arg(long)]
        output: Option<String>,
    },
    /// Apply exported catalog YAML to the cluster (cluster-scoped CRDs)
    Sync {
        /// Namespace context label only (CRDs are cluster-scoped)
        #[arg(long, default_value = "default")]
        namespace: String,
    },
    /// List VMTemplate and VMProfile CRDs from the connected cluster
    List {
        /// Show templates only
        #[arg(long)]
        templates: bool,
        /// Show profiles only
        #[arg(long)]
        profiles: bool,
    },
}

/// Dashboard login accounts (username+password, backed by the `veyron-users`
/// Secret and verified by `POST /api/v1/auth/login`). Distinct from the
/// simulated `users-list`/`users-create`/`users-assign-role` RBAC preview
/// commands, which are not backed by real storage.
#[derive(Subcommand, Debug)]
pub enum AuthUserCommands {
    /// Create a dashboard login account (password is prompted, never an arg).
    Create {
        /// Username
        username: String,
        /// Role: admin, write, or readonly
        #[arg(long, default_value = "readonly")]
        role: String,
        /// Display name shown in the dashboard (defaults to the username)
        #[arg(long)]
        display_name: Option<String>,
    },
    /// List dashboard login accounts (never prints password hashes).
    List {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
    /// Delete a dashboard login account (refuses to delete the last admin).
    Delete {
        /// Username
        username: String,

        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
    },
    /// Reset a dashboard login account's password (prompted, never an arg).
    SetPassword {
        /// Username
        username: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum AiCommands {
    /// VM health report (Veyron Doctor)
    Doctor {
        /// VM name
        name: String,
    },
    /// Why is this VM pending / unschedulable?
    Scheduling {
        /// VM name
        name: String,
    },
    /// Translate a Kubernetes / Kairon error
    Explain {
        /// Raw error message
        message: String,
    },
    /// Generate VirtualMachine YAML with cluster validation
    Yaml {
        /// VM name
        #[arg(long)]
        name: Option<String>,
        /// Template (e.g. windows-2022, ubuntu-22.04)
        #[arg(long)]
        template: Option<String>,
        /// CPU cores
        #[arg(long)]
        cpus: Option<u32>,
        /// Memory (e.g. 32Gi)
        #[arg(long)]
        memory: Option<String>,
        /// Root disk size
        #[arg(long)]
        disk: Option<String>,
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Recommend a VM profile from workload description
    Recommend {
        /// Workload description
        description: String,
    },
    /// Fleet backup coverage (snapshots, schedules, Velero)
    Backup,
    /// Fleet or per-VM cost analysis (OpenCost or reference rates)
    Cost {
        /// VM name (optional — fleet sweep when omitted)
        #[arg(long)]
        name: Option<String>,
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Per-VM network posture
    Network {
        /// VM name
        name: String,
    },
    /// QEMU guest-agent and in-guest signals
    Guest {
        /// VM name
        name: String,
    },
    /// In-guest filesystem usage (guest-exec df / Get-PSDrive)
    Filesystem {
        /// VM name
        name: String,
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Fleet PVC pressure and snapshot sprawl
    Storage,
    /// Security exposure, drift, and policies
    Security {
        /// VM name (optional — fleet sweep when omitted)
        #[arg(long)]
        name: Option<String>,
    },
    /// Fleet CPU/memory hotspots
    Performance {
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// GitOps repos, drift, and Argo/Flux presence
    Gitops {
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Heuristic 30-day capacity forecast
    Forecast {
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Optional observability / FinOps backend wiring
    Integrations {
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Fleet scheduling pressure (pending VMs)
    Pending {
        /// Output format (text, json)
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// VM hardening and compliance gaps
    Compliance {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Metrics/logs/traces stack discovery
    Observability {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Cilium agents and network policies
    Cilium {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Node capacity and pressure
    Nodes {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// VeyronVM operator drift
    Drift {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Warning events narrative
    Alerts {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Fleet availability SLO
    Slo {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Live migration status
    Migrations {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// ResourceQuota pressure
    Quotas {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Template catalog sync health
    Catalog {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Velero backup/restore DR readiness
    VeleroDr {
        #[arg(short, long, default_value = "text")]
        output: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Create a new VM
    #[command(
        after_help = "Examples:\n  veyron create demo --template ubuntu-24.04\n  veyron create db-1 -t debian-12 --cpus 4 --memory 8Gi --disk-size 50Gi\n  veyron create demo -t ubuntu-24.04 --dry-run     # show the manifest, create nothing"
    )]
    Create {
        /// VM name
        name: String,

        /// Use a template, for example ubuntu-24.04 (`veyron templates` lists them)
        #[arg(short, long)]
        template: Option<String>,

        /// Load configuration from file
        #[arg(short, long)]
        from_file: Option<String>,

        /// Number of CPU cores
        #[arg(long)]
        cpus: Option<u32>,

        /// Memory size (e.g., 4Gi, 8Gi)
        #[arg(long)]
        memory: Option<String>,

        /// Disk size (e.g., 20Gi, 40Gi)
        #[arg(long)]
        disk_size: Option<String>,

        /// Storage class for disks
        #[arg(long)]
        storage_class: Option<String>,

        /// OCI image to boot from, for example quay.io/containerdisks/ubuntu:24.04
        #[arg(long)]
        container_disk: Option<String>,

        /// Cloud-init user data file
        #[arg(long)]
        cloud_init: Option<String>,

        /// Do not apply Veyron internet egress policy (CiliumNetworkPolicy / NetworkPolicy)
        #[arg(long)]
        no_internet: bool,

        /// Attach GPUs: a count ("2"), a device-plugin resource
        /// ("nvidia.com/gpu"), or "RESOURCE:COUNT" ("nvidia.com/GRID_T4-2Q:2").
        /// Passthrough GPU VMs can never live-migrate.
        #[arg(long)]
        gpu: Option<String>,

        /// Hypervisor backend: auto, qemu, cloud-hypervisor, firecracker or flux-vm (default: Kairon's choice, qemu)
        #[arg(long, value_parser = ["auto", "qemu", "cloud-hypervisor", "firecracker", "flux-vm"])]
        backend: Option<String>,

        /// Network mode: user (default), tap or macvtap. flux-vm and firecracker need tap, usually with --netns
        #[arg(long, value_parser = ["user", "tap", "macvtap"])]
        network: Option<String>,

        /// Give the VM its own network namespace (tap only; flux-vm and firecracker usually need it)
        #[arg(long)]
        netns: bool,

        /// Boot image path on the node, for flux-vm and firecracker raw images (for example /var/lib/fluxvm/images/ubuntu.raw)
        #[arg(long)]
        image_path: Option<String>,

        /// Dry run (don't create, just show manifest)
        #[arg(long)]
        dry_run: bool,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// List VMs in the namespace
    #[command(
        after_help = "Examples:\n  veyron list\n  veyron ls --namespace dev\n  veyron ls --all-namespaces -o json"
    )]
    #[command(visible_alias = "ls")]
    List {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Get details of a VM
    #[command(after_help = "Examples:\n  veyron get demo\n  veyron get demo -o json")]
    #[command(visible_alias = "describe")]
    Get {
        /// VM name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Delete a VM
    #[command(
        after_help = "Examples:\n  veyron delete demo            # asks first\n  veyron delete demo --yes      # no prompt (scripts)"
    )]
    #[command(visible_alias = "rm")]
    Delete {
        /// VM name
        name: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Show a VM's egress policy (mode and rules)
    #[command(after_help = "Example:\n  veyron egress-show demo -o json")]
    EgressShow {
        /// VM name
        vm: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List egress presets
    #[command(after_help = "Example:\n  veyron egress-presets -o json")]
    EgressPresets {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Replace a VM's egress policy with a preset
    #[command(after_help = crate::handlers::egress_cli::APPLY_AFTER_HELP)]
    EgressApply {
        /// VM name
        vm: String,

        /// Preset id (see `veyron egress-presets`)
        #[arg(long)]
        preset: String,

        /// Show what would change and stop
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Add one allow rule to a VM's egress policy
    #[command(after_help = crate::handlers::egress_cli::ADD_AFTER_HELP)]
    EgressAdd {
        /// VM name
        vm: String,

        /// Destination network, e.g. 203.0.113.0/24 or 10.1.0.5/32
        #[arg(long)]
        cidr: String,

        /// Destination port
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,

        /// Protocol (tcp or udp)
        #[arg(long, default_value = "tcp", value_parser = ["tcp", "udp"])]
        proto: String,

        /// Note shown next to the rule
        #[arg(long)]
        note: Option<String>,

        /// Show what would change and stop
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Start a VM
    #[command(after_help = "Example:\n  veyron start demo")]
    Start {
        /// VM name
        name: String,
    },

    /// Stop a VM
    #[command(after_help = "Example:\n  veyron stop demo")]
    Stop {
        /// VM name
        name: String,
    },

    /// Restart a VM
    #[command(after_help = "Example:\n  veyron restart demo")]
    Restart {
        /// VM name
        name: String,
    },

    /// Ask the guest OS to reboot itself through the guest agent (the machine keeps running)
    #[command(
        after_help = "Examples:\n  veyron guest-reboot demo\n  veyron guest-reboot demo --yes\n  Needs a connected guest agent (see `veyron guest-status`); otherwise use `veyron restart`.\n  Also needs KAIRON_NODE_CONSOLE_TOKEN (see `veyron doctor`)."
    )]
    GuestReboot {
        /// VM name
        name: String,
        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },

    /// Show disk usage inside a guest (read through the guest agent)
    #[command(
        after_help = "Examples:\n  veyron guest-filesystems demo\n  veyron guest-filesystems demo -o json\n  Needs a connected guest agent and KAIRON_NODE_CONSOLE_TOKEN (see `veyron doctor`)."
    )]
    GuestFilesystems {
        /// VM name
        name: String,
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show whether a guest agent is connected
    #[command(
        after_help = "Examples:\n  veyron guest-status demo\n  veyron guest-status demo -o json\n  Needs KAIRON_NODE_CONSOLE_TOKEN when the machine is running (see `veyron doctor`)."
    )]
    GuestStatus {
        /// VM name
        name: String,
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Pause a running VM
    Pause {
        /// VM name
        name: String,
    },

    /// Unpause a paused VM
    Unpause {
        /// VM name
        name: String,
    },

    /// Hotplug a PVC onto a running VM (`spec.disks`)
    #[command(
        after_help = "Examples:\n  veyron volume-add demo --volume-name data --pvc data-pvc\n  veyron volume-add demo --volume-name data --pvc data-pvc --dry-run   # preview only"
    )]
    VolumeAdd {
        /// VM name
        name: String,
        /// Volume name to attach in the VM spec
        #[arg(long)]
        volume_name: String,
        /// Existing PVC name
        #[arg(long)]
        pvc: String,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a hotplug volume (`spec.disks`)
    #[command(
        after_help = "Asks first. When stdin is not a terminal, --yes is required.\n\nExamples:\n  veyron volume-remove demo --volume-name data\n  veyron volume-remove demo --volume-name data --yes       # no prompt (scripts)\n  veyron volume-remove demo --volume-name data --dry-run   # preview only"
    )]
    VolumeRemove {
        /// VM name
        name: String,
        #[arg(long)]
        volume_name: String,
        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Resize VM CPU and/or memory (requires restart to take effect)
    #[command(
        after_help = "Examples:\n  veyron resize demo --cpus 4\n  veyron resize demo --cpus 4 --memory 8Gi && veyron restart demo\n  veyron resize demo --cpus 4 --dry-run   # preview only"
    )]
    Resize {
        /// VM name
        name: String,

        /// Number of CPU cores
        #[arg(long)]
        cpus: Option<u32>,

        /// Memory size (e.g., 4Gi, 8Gi)
        #[arg(long)]
        memory: Option<String>,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Grow a VM's CPU count and/or memory, live when the controller can (Day-2)
    #[command(
        after_help = "Examples:\n  veyron hotplug demo --cpus 4\n  veyron hotplug demo --memory 8Gi --dry-run   # preview only"
    )]
    Hotplug {
        /// VM name
        name: String,
        /// New total CPU count (`--sockets` is the old name of this flag)
        #[arg(long, alias = "sockets")]
        cpus: Option<u32>,
        /// New guest memory (e.g., 4Gi)
        #[arg(long)]
        memory: Option<String>,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Set a VM's run strategy (Always | Manual | Halted | RerunOnFailure)
    #[command(
        after_help = "Examples:\n  veyron run-strategy demo Manual\n  veyron run-strategy demo Halted --dry-run   # preview only"
    )]
    RunStrategy {
        /// VM name
        name: String,
        /// Run strategy (Halted and Manual power the VM off)
        #[arg(value_enum, ignore_case = true)]
        strategy: RunStrategyArg,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Cordon a node — mark unschedulable (Day-2 maintenance)
    Cordon {
        /// Node name
        node: String,
    },

    /// Uncordon a node — mark schedulable again
    Uncordon {
        /// Node name
        node: String,
    },

    /// SSH into a running VM
    #[command(
        after_help = "Examples:\n  veyron ssh demo --user ubuntu\n  Needs an address your machine can reach; a VM on user-mode NAT has none (use the console terminal)."
    )]
    Ssh {
        /// VM name
        name: String,
        /// SSH user. Cloud images reject root, so pass the image user (for example `--user ubuntu`)
        #[arg(long, default_value = "root")]
        user: String,
    },

    /// Show a VM's runtime log (the FluxVM/QEMU log, read through the node relay)
    #[command(
        after_help = "Examples:\n  veyron logs demo\n  veyron logs demo --follow --tail 50\n  Needs KAIRON_NODE_CONSOLE_TOKEN, VEYRON_KAIRON_NODE_URL and VEYRON_KAIRON_NODE_TLS_INSECURE (see `veyron doctor`)."
    )]
    #[command(visible_alias = "log")]
    Logs {
        /// VM name
        name: String,
        /// Follow log output (not supported yet: the current log is printed)
        #[arg(short, long)]
        follow: bool,
        /// Number of lines to show
        #[arg(long, default_value = "100")]
        tail: u32,
    },

    /// Generate a VM config (YAML) without creating it
    ///
    /// Prints a Veyron VM config you can edit and pass to `veyron create -f`. Add --machine to print the
    /// Kairon Machine manifest instead.
    #[command(
        after_help = "Examples:\n  veyron generate demo -t ubuntu-24.04 -o demo.yaml      # then: veyron create demo -f demo.yaml\n  veyron generate demo -t ubuntu-24.04 --machine          # the Kairon Machine manifest"
    )]
    #[command(visible_alias = "gen")]
    Generate {
        /// VM name
        name: String,

        /// Use a template
        #[arg(short, long)]
        template: Option<String>,

        /// Load configuration from file
        #[arg(short, long)]
        from_file: Option<String>,

        /// Number of CPU cores
        #[arg(long)]
        cpus: Option<u32>,

        /// Memory size
        #[arg(long)]
        memory: Option<String>,

        /// Disk size
        #[arg(long)]
        disk_size: Option<String>,

        /// Output file (defaults to stdout)
        #[arg(short, long)]
        output: Option<String>,

        /// Output format (yaml, json)
        #[arg(long, default_value = "yaml")]
        format: String,

        /// Generate a Kairon Machine manifest instead of VMConfig
        #[arg(long)]
        machine: bool,
    },

    /// List available templates
    Templates {
        /// Group templates by OS family
        #[arg(long)]
        by_family: bool,

        /// Template source: "builtin" (default) or "cluster" (VMTemplate CRDs; requires operator CRDs)
        #[arg(long, value_name = "SOURCE")]
        source: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Template catalog export and cluster sync (VMTemplate / VMProfile CRDs)
    Catalog {
        #[command(subcommand)]
        action: CatalogAction,
    },

    /// Show template details
    Template {
        /// Template name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Validate a VM configuration file
    #[command(after_help = "Example:\n  veyron validate vm.yaml")]
    Validate {
        /// Path to configuration file
        file: String,
    },

    /// Show detailed VM status with resource information
    #[command(after_help = "Examples:\n  veyron status demo\n  veyron status demo --watch")]
    #[command(visible_alias = "stat")]
    Status {
        /// VM name
        name: String,

        /// Watch mode - continuously update status
        #[arg(short, long)]
        watch: bool,

        /// Update interval in seconds (for watch mode)
        #[arg(long, default_value = "3")]
        interval: u64,

        /// Output format (watch mode supports table only)
        #[arg(short, long, default_value = "table", value_parser = ["table", "json", "yaml"])]
        output: String,
    },

    /// Clone an existing VM
    #[command(
        after_help = "Examples:\n  veyron clone demo demo-copy\n  veyron clone demo demo-copy --start"
    )]
    Clone {
        /// Source VM name
        source: String,

        /// New VM name
        target: String,

        /// Start the cloned VM immediately
        #[arg(long)]
        start: bool,
    },

    /// Show requested CPU and memory per VM and in total (sizes, not live usage)
    #[command(visible_alias = "top")]
    Resources {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Sort by
        #[arg(long, default_value = "name", value_parser = ["name", "cpu", "memory"])]
        sort_by: String,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json", "yaml"])]
        output: String,
    },

    /// Export VM configuration
    Export {
        /// VM name
        name: String,

        /// Output file (defaults to stdout)
        #[arg(short, long)]
        output: Option<String>,

        /// Export as a Kairon Machine manifest
        #[arg(long)]
        machine: bool,
    },

    /// Interactive VM creation wizard
    #[command(visible_alias = "wiz")]
    Wizard {
        /// VM name (optional, will prompt if not provided)
        name: Option<String>,
    },

    /// Create multiple VMs from a batch configuration file
    Batch {
        /// Path to batch configuration file (YAML/JSON)
        file: String,

        /// Namespace override for all VMs
        #[arg(short, long)]
        namespace: Option<String>,

        /// Dry run - show what would be created
        #[arg(long)]
        dry_run: bool,

        /// Continue on errors instead of stopping
        #[arg(long)]
        continue_on_error: bool,
    },

    // ========== INNOVATIVE FEATURES ==========
    /// List VM resource profiles (dev, prod, high-perf, etc.)
    Profiles {
        /// Show detailed information
        #[arg(short, long)]
        details: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show specific profile details
    Profile {
        /// Profile name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Create a custom profile
    ProfileCreate {
        /// Profile name (lowercase alphanumeric with hyphens)
        name: String,

        /// CPU cores (required unless --from-file is given)
        #[arg(long, required_unless_present = "from_file")]
        cpus: Option<u32>,

        /// CPU sockets
        #[arg(long, default_value = "1")]
        sockets: u32,

        /// CPU threads per core
        #[arg(long, default_value = "1")]
        threads: u32,

        /// Memory (e.g., 4Gi, 512Mi, 16G); required unless --from-file is given
        #[arg(long, required_unless_present = "from_file")]
        memory: Option<String>,

        /// Disk size (e.g., 10Gi, 500G); required unless --from-file is given
        #[arg(long, required_unless_present = "from_file")]
        disk_size: Option<String>,

        /// Profile description
        #[arg(long)]
        description: Option<String>,

        /// Use cases (comma-separated)
        #[arg(long)]
        use_cases: Option<String>,

        /// Recommended OS templates (comma-separated)
        #[arg(long)]
        recommended_os: Option<String>,

        /// Load the whole profile from a YAML file (name, description, cpu_cores,
        /// cpu_sockets, cpu_threads, memory, disk_size, use_cases, recommended_os).
        /// The file's name must match NAME; the sizing flags cannot be combined with it.
        #[arg(long, conflicts_with_all = &["cpus", "memory", "disk_size", "description", "use_cases", "recommended_os"])]
        from_file: Option<String>,
    },

    /// Edit a custom profile
    ProfileEdit {
        /// Profile name
        name: String,

        /// CPU cores
        #[arg(long)]
        cpus: Option<u32>,

        /// CPU sockets
        #[arg(long)]
        sockets: Option<u32>,

        /// CPU threads per core
        #[arg(long)]
        threads: Option<u32>,

        /// Memory (e.g., 4Gi, 512Mi, 16G)
        #[arg(long)]
        memory: Option<String>,

        /// Disk size (e.g., 10Gi, 500G)
        #[arg(long)]
        disk_size: Option<String>,

        /// Profile description
        #[arg(long)]
        description: Option<String>,

        /// Use cases (comma-separated)
        #[arg(long)]
        use_cases: Option<String>,

        /// Recommended OS templates (comma-separated)
        #[arg(long)]
        recommended_os: Option<String>,
    },

    /// Delete a custom profile
    ProfileDelete {
        /// Profile name
        name: String,

        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },

    /// List multi-VM blueprints (LAMP, Kubernetes, 3-tier, etc.), kept in the cluster
    ///
    /// Needs --namespace set to the namespace veyron-api runs in (usually veyron-system).
    Blueprints {
        /// Filter by tag
        #[arg(short, long)]
        tag: Option<String>,

        /// Show detailed information
        #[arg(short, long)]
        details: bool,
    },

    /// Show specific blueprint details
    Blueprint {
        /// Blueprint name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Create a custom blueprint
    BlueprintCreate {
        /// Blueprint name (lowercase alphanumeric with hyphens)
        name: String,

        /// Load blueprint from YAML file
        #[arg(long)]
        from_file: String,

        /// Blueprint description
        #[arg(long)]
        description: Option<String>,
    },

    /// Edit a cluster blueprint (a new description, or a whole definition from a file)
    BlueprintEdit {
        /// Blueprint name
        name: String,

        /// Blueprint description
        #[arg(long)]
        description: Option<String>,

        /// Replace the definition from a YAML file (the name is kept)
        #[arg(long)]
        from_file: Option<String>,
    },

    /// Delete a custom blueprint
    BlueprintDelete {
        /// Blueprint name
        name: String,

        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },

    /// Validate a blueprint file
    BlueprintValidate {
        /// Path to blueprint YAML file
        file: String,

        /// Show detailed validation report
        #[arg(short, long)]
        detailed: bool,
    },

    /// Deploy a multi-VM blueprint
    Deploy {
        /// Blueprint name
        blueprint: String,

        /// Name prefix for VMs (default: blueprint name)
        #[arg(short, long)]
        prefix: Option<String>,

        /// Start VMs after creation
        #[arg(long)]
        start: bool,

        /// Dry run (the default): show the plan and its hash, create nothing
        #[arg(long)]
        dry_run: bool,

        /// Create the VMs; needs --plan-hash and --confirm
        #[arg(long)]
        apply: bool,

        /// The plan hash printed by the dry run
        #[arg(long)]
        plan_hash: Option<String>,

        /// The blueprint name, typed
        #[arg(long)]
        confirm: Option<String>,

        /// Namespace the VMs are created in (--namespace is where veyron-api keeps blueprints)
        #[arg(long, default_value = "default")]
        vm_namespace: String,
    },

    /// Run health check on a VM configuration or running VM
    Health {
        /// VM name (for running VM) or config file path
        target: String,

        /// Show detailed checks
        #[arg(short, long)]
        detailed: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Get resource recommendations for a workload
    Recommend {
        /// Workload type (web, database, cache, ci, etc.)
        workload: String,

        /// Show alternative profiles
        #[arg(short, long)]
        alternatives: bool,
    },

    // ========== VM SNAPSHOTS & BACKUP ==========
    /// Create a VM snapshot
    SnapshotCreate {
        /// VM name
        vm: String,

        /// Snapshot name (optional, auto-generated if not provided)
        #[arg(short, long)]
        name: Option<String>,

        /// Description of the snapshot
        #[arg(short, long)]
        description: Option<String>,
    },

    /// List snapshots
    SnapshotList {
        /// VM name (optional, shows all snapshots if not provided)
        vm: Option<String>,

        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show snapshot details
    SnapshotGet {
        /// Snapshot name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Delete a snapshot
    SnapshotDelete {
        /// Snapshot name
        name: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Restore VM from snapshot
    #[command(
        after_help = "--in-place overwrites the existing VM: it asks first, and when stdin is not a terminal --yes is required. Restoring to a new VM does not ask. A snapshot that holds running state (memory) cannot make a new VM: it needs --in-place.\n\nExamples:\n  veyron snapshot-restore snap1 --target demo-copy\n  veyron snapshot-restore snap1 --in-place --yes      # no prompt (scripts)\n  veyron snapshot-restore snap1 --in-place --dry-run  # preview only"
    )]
    SnapshotRestore {
        /// Snapshot name
        snapshot: String,

        /// Target VM name (if different from original)
        #[arg(short, long)]
        target: Option<String>,

        /// Restore in-place (overwrite existing VM)
        #[arg(long)]
        in_place: bool,

        /// Start VM after restore
        #[arg(long)]
        start: bool,

        /// Skip the --in-place confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    // ========== PERFORMANCE MONITORING ==========
    /// Show live performance monitoring for a machine
    MonitorLive {
        /// Machine name
        vm: String,

        /// Update interval in seconds (at least 1)
        #[arg(short, long, default_value = "5", value_parser = clap::value_parser!(u64).range(1..))]
        interval: u64,
    },

    /// Get the current performance sample for a machine (Veyron keeps no usage history)
    MonitorStats {
        /// Machine name
        vm: String,

        /// Output format (table, json, yaml, summary)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Compare performance of multiple machines
    MonitorCompare {
        /// Machine names to compare (at least 2)
        vms: Vec<String>,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show top machines by resource usage
    MonitorTop {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Sort by: cpu (lifetime CPU average), memory (bytes the host holds for the machine),
        /// disk (bytes read and written since start; filesystem fill is not measured), score
        #[arg(long, default_value = "score")]
        sort_by: String,

        /// Number of machines to show
        #[arg(short, long, default_value = "10")]
        limit: usize,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== DISK MANAGEMENT ==========
    /// Expand a machine's disk (the PVC must belong to the machine; it cannot shrink)
    DiskExpand {
        /// Machine name
        vm: String,

        /// Disk (volume) name
        disk: String,

        /// New size (e.g., 100Gi); must be larger than the current size
        size: String,

        /// PVC name (must be one of the machine's own PVCs; default: the PVC behind the disk)
        #[arg(long)]
        pvc: Option<String>,

        /// Show the expansion plan without changing anything
        #[arg(long = "dry-run", visible_alias = "plan")]
        dry_run: bool,

        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },

    /// Show the disks of a machine (guest filesystem usage is not measured, so status is Unknown)
    DiskHealth {
        /// Machine name
        vm: String,

        /// Show detailed disk information
        #[arg(short, long)]
        detailed: bool,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Generate filesystem expansion script (takes no VM name: the script runs inside the guest; -d is the guest device)
    #[command(
        override_usage = "veyron disk-script [-f FILESYSTEM] [-d DEVICE] [--vg VG] [--lv LV] [--partition N] [-o FILE]"
    )]
    DiskScript {
        /// Filesystem type (ext4, xfs, lvm, lvm-xfs, btrfs)
        #[arg(short, long, default_value = "lvm")]
        filesystem: String,

        /// Device path (e.g., /dev/vda)
        #[arg(short, long, default_value = "/dev/vda")]
        device: String,

        /// LVM volume group in the guest (lvm filesystems)
        #[arg(long, default_value = "ubuntu-vg")]
        vg: String,

        /// LVM logical volume in the guest (lvm filesystems)
        #[arg(long, default_value = "ubuntu-lv")]
        lv: String,

        /// Partition number on the device that holds the filesystem or LVM physical volume
        #[arg(long, default_value = "3")]
        partition: u32,

        /// Output file (defaults to stdout)
        #[arg(short, long)]
        output: Option<String>,

        /// Generate dry-run script
        #[arg(long)]
        dry_run: bool,
    },

    /// List machine disks and their allocated sizes (usage inside the guest is not measured)
    DiskUsage {
        /// Machine name (optional, shows all machines if not provided)
        vm: Option<String>,

        /// Sort by (name, size)
        #[arg(long, default_value = "name")]
        sort_by: String,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== NETWORK MANAGEMENT ==========
    /// List network interfaces for a machine
    NetworkList {
        /// Machine name
        vm: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show network interface details
    NetworkGet {
        /// Machine name
        vm: String,

        /// Interface name
        interface: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Network bandwidth (not available: fails, Kairon reports no network usage per machine)
    NetworkBandwidth {
        /// Machine name
        vm: String,
    },

    /// Network traffic analysis (not available: fails, Kairon reports no network usage per machine)
    NetworkTraffic {
        /// Machine name
        vm: String,
    },

    /// List network policies
    NetworkPolicies {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show network policy details (not supported: fails with a kubectl pointer)
    NetworkPolicy {
        /// Policy name
        name: String,
    },

    // ========== VM MIGRATION & HIGH AVAILABILITY ==========
    /// Migrate a VM to another node
    Migrate {
        /// VM name
        vm: String,

        /// Target node (auto-select if not specified)
        #[arg(short, long)]
        target_node: Option<String>,

        /// Migration type (live, offline, post-copy); anything else is an error
        #[arg(long, default_value = "live")]
        migration_type: String,

        /// Show migration plan without executing
        #[arg(long, visible_alias = "dry-run")]
        plan: bool,

        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
    },

    /// Show migration status
    MigrationStatus {
        /// VM name
        vm: String,

        /// Watch mode - continuously update status
        #[arg(short, long)]
        watch: bool,

        /// Update interval in seconds (for watch mode)
        #[arg(long, default_value = "5")]
        interval: u64,
    },

    /// List migrations
    MigrationList {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Filter by the migration's phase, matched whole (pending, running, succeeded, failed, ...)
        #[arg(long)]
        state: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List Kairon machine sets
    MachinesetList {
        /// Show all namespaces
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show one Kairon machine set
    MachinesetGet {
        /// Machine set name
        name: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Scale a Kairon machine set (0 to 200 replicas)
    #[command(
        after_help = "Examples:\n  veyron machineset-scale web --replicas 5\n  veyron machineset-scale web --replicas 2 --yes   # scaling down deletes machines and their disks\n  veyron machineset-scale web --replicas 8 --dry-run"
    )]
    MachinesetScale {
        /// Machine set name
        name: String,

        /// Desired replica count (0 to 200)
        #[arg(long)]
        replicas: u64,

        /// Skip the confirmation when scaling down (scaling down deletes machines and their disks)
        #[arg(short, long)]
        yes: bool,

        /// Show what would change without changing it
        #[arg(long)]
        dry_run: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Evacuate/drain a node
    EvacuateNode {
        /// Node name
        node: String,

        /// Reason for evacuation (recorded on the node as an annotation)
        #[arg(short, long)]
        reason: Option<String>,

        /// Migrations started at a time; the next batch starts when the current one has finished
        #[arg(long, default_value = "2")]
        max_parallel: u32,

        /// Stop starting and waiting for migrations after this many seconds (running ones are left running)
        #[arg(long, default_value = "3600")]
        timeout: u64,

        /// Also migrate machines with passthrough devices (bypasses Kairon's device guard)
        #[arg(long)]
        force: bool,

        /// Show the plan without cordoning or migrating anything
        #[arg(long, visible_alias = "dry-run")]
        plan: bool,

        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
    },

    /// Show the status of the last evacuation of a node (fails if the node was never evacuated)
    EvacuationStatus {
        /// Node name
        node: String,

        /// Watch mode - continuously update status
        #[arg(short, long)]
        watch: bool,
    },

    // ========== BACKUP & DISASTER RECOVERY ==========
    /// Create a VM backup (a Kairon snapshot of the VM)
    BackupCreate {
        /// VM name
        vm: String,

        /// Backup name (auto-generated if not specified)
        #[arg(short, long)]
        name: Option<String>,
    },

    /// List backups
    BackupList {
        /// VM name (optional, shows all if not specified)
        vm: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show backup details
    BackupGet {
        /// Backup name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Delete a backup
    BackupDelete {
        /// Backup name
        name: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Restore VM from backup
    #[command(
        after_help = "Asks first. When stdin is not a terminal, --yes is required.\nA row of type Backup in backup-list is restored in place into its own halted VM, so --target and --start do not apply.\n\nExamples:\n  veyron backup-restore b1 --target demo-copy\n  veyron backup-restore b1 --target demo-copy --yes       # no prompt (scripts)\n  veyron backup-restore b1 --target demo-copy --dry-run   # preview only"
    )]
    BackupRestore {
        /// Backup name
        backup: String,

        /// Target VM name (defaults to <vm>-restored-<timestamp>)
        #[arg(short, long)]
        target: Option<String>,

        /// Start VM after restore
        #[arg(long)]
        start: bool,
        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Check a backup's snapshot state (exists, ready, not failed); disk contents are not read
    BackupVerify {
        /// Backup name
        name: String,
    },

    /// List the cluster's backup schedules (Kairon MachineBackupPolicy objects)
    BackupSchedules {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Create a backup schedule for one VM (incremental S3 backups run by Kairon)
    BackupScheduleCreate {
        /// Schedule name (object name; defaults to <vm>-backup when empty)
        name: String,

        /// Time between backups: hourly, daily, weekly, monthly, or an interval such as 30m, 6h, 1d (at least 5m)
        #[arg(long)]
        schedule: String,

        /// The VM to back up (required: a schedule covers one machine)
        #[arg(long)]
        vm: Option<String>,

        /// Time between full backups (default 168h)
        #[arg(long)]
        full_every: Option<String>,

        /// Keep the newest backup of each of the last N hours (0 = no limit)
        #[arg(long, default_value = "0")]
        keep_hourly: u32,

        /// Keep the newest backup of each of the last N days (0 = no limit)
        #[arg(long, default_value = "0")]
        keep_daily: u32,

        /// Keep the newest backup of each of the last N months (0 = no limit)
        #[arg(long, default_value = "0")]
        keep_monthly: u32,

        /// S3 endpoint URL
        #[arg(long)]
        s3_endpoint: Option<String>,

        /// S3 bucket
        #[arg(long)]
        s3_bucket: Option<String>,

        /// S3 region
        #[arg(long)]
        s3_region: Option<String>,

        /// S3 key prefix
        #[arg(long)]
        s3_prefix: Option<String>,

        /// Secret holding accessKeyId and secretAccessKey (labelled kairon.zyvor.dev/backup-credentials=true)
        #[arg(long)]
        credentials_secret: Option<String>,

        /// Secret holding the AES key `key`; backups are not encrypted when omitted
        #[arg(long)]
        encryption_key_secret: Option<String>,
    },

    /// Show a disaster recovery plan (Kairon MachineRecoveryPlan); fails if it does not exist
    RecoveryPlan {
        /// Plan name
        name: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Restore the newest ready snapshot of every VM in the namespace (the plan must exist)
    RecoveryExecute {
        /// Plan name
        plan: String,

        /// Dry run - show exactly what would be restored, change nothing
        #[arg(long)]
        dry_run: bool,

        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
    },

    // ========== SECURITY & COMPLIANCE ==========
    /// Scan VM for security vulnerabilities (needs VEYRON_TRIVY_URL pointing at a scan API; exits non-zero when not scanned)
    SecurityScan {
        /// VM name
        vm: String,

        /// Scan type (quick, standard, deep, compliance)
        #[arg(long, default_value = "standard")]
        scan_type: String,

        /// Include container scanning
        #[arg(long)]
        containers: bool,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Score a VM from scanner findings (VEYRON_TRIVY_URL) or from files in <config dir>/veyron/vulnerabilities; the files are not tied to a VM
    SecurityAssess {
        /// VM name
        vm: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Show the hardening checklist (does not apply anything to the VM)
    SecurityHarden {
        /// VM name (label only; the VM is not contacted)
        vm: String,

        /// Hardening profile (cis, stig)
        #[arg(short, long, default_value = "cis")]
        profile: String,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List hardening profiles (cis, stig)
    SecurityProfiles {
        /// Show detailed information
        #[arg(short, long)]
        details: bool,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Run compliance check (exits non-zero when the VM is not compliant)
    ComplianceCheck {
        /// VM name
        vm: String,

        /// Compliance framework (pci-dss, hipaa, soc2)
        #[arg(short, long, default_value = "pci-dss")]
        framework: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List audit events from local audit files in <config dir>/veyron/audit (not the cluster audit trail)
    AuditList {
        /// VM name (optional, shows all if not provided)
        vm: Option<String>,

        /// Event type filter (e.g. authentication, vm-operation)
        #[arg(long)]
        event_type: Option<String>,

        /// Severity filter (critical, high, medium, low, info)
        #[arg(long)]
        severity: Option<String>,

        /// Show only security events
        #[arg(long)]
        security_only: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Show a stored audit log or event by ID from local audit files
    AuditGet {
        /// Log ID or event ID
        log_id: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Show audit statistics computed from local audit files
    AuditStats {
        /// VM name (optional, shows all if not provided)
        vm: Option<String>,

        /// Time period (24h, 7d, 30d, 90d)
        #[arg(short, long, default_value = "7d")]
        period: String,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== COST MANAGEMENT & OPTIMIZATION ==========
    /// Estimate machine costs from configured sizes (not billing or usage)
    ///
    /// Prices Machines with static reference rates over the period.
    ///
    /// Examples:
    ///   veyron cost-analyze
    ///   veyron cost-analyze my-vm --period 7d -o json
    CostAnalyze {
        /// VM name (optional; omit to list every VM in the namespace)
        vm: Option<String>,

        /// Period: <N>d (7d, 30d, 90d, 180d, 365d, ...) or daily, weekly, monthly, yearly
        #[arg(short, long, default_value = "30d")]
        period: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Summarise estimated machine costs across namespaces
    ///
    /// Examples:
    ///   veyron cost-summary --period 90d
    ///   veyron cost-summary --namespace dev --group-by namespace -o json
    CostSummary {
        /// Namespace filter (default: all namespaces)
        #[arg(short, long)]
        namespace: Option<String>,

        /// Period: <N>d (7d, 30d, 90d, 180d, 365d, ...) or daily, weekly, monthly, yearly
        #[arg(short, long, default_value = "30d")]
        period: String,

        /// Group by (namespace only; team and project are not implemented)
        #[arg(long)]
        group_by: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Generate an estimated cost report for the last day/week/month/quarter/year
    ///
    /// Uses current machine sizes held for the whole period; no cost history is stored.
    ///
    /// Examples:
    ///   veyron cost-report --report-type quarterly --format csv --file q.csv
    CostReport {
        /// Report type (daily, weekly, monthly, quarterly, yearly)
        #[arg(short, long, default_value = "monthly")]
        report_type: String,

        /// Export format (json, csv, yaml)
        #[arg(short, long, default_value = "json")]
        format: String,

        /// Write the report to this file (defaults to stdout)
        #[arg(long)]
        file: Option<String>,

        /// Deprecated alias for --file (kept for old scripts; -o is the output format elsewhere)
        #[arg(short = 'o', long = "output", hide = true)]
        output: Option<String>,
    },

    /// List budgets (server-side; set VEYRON_URL and VEYRON_API_KEY)
    ///
    /// Examples:
    ///   veyron budget-list -o json
    BudgetList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Create a monthly budget through the API (needs an Admin API key)
    ///
    /// Scopes: all, namespace:NAME, label:KEY=VALUE (a machine label) or tenant:ID.
    /// Each threshold alerts once per month; spend is the projected monthly run-rate.
    ///
    /// Examples:
    ///   veyron budget-create dev-budget --amount 1000 --scope namespace:dev --alert-threshold 50,80,100
    ///   veyron budget-create red --amount 400 --scope label:team=red
    BudgetCreate {
        /// Budget name (lowercase letters, digits, '-')
        name: String,

        /// Monthly limit (in the configured currency, above 0)
        #[arg(short, long)]
        amount: f64,

        /// Budget period (only monthly is stored)
        #[arg(short, long, default_value = "monthly")]
        period: String,

        /// Scope: all, namespace:NAME, label:KEY=VALUE or tenant:ID
        #[arg(short, long, default_value = "all")]
        scope: String,

        /// Alert thresholds in percent of the limit, comma separated (default 80,100)
        #[arg(long, value_delimiter = ',')]
        alert_threshold: Vec<f64>,
    },

    /// Show a budget with its current projected run-rate
    ///
    /// Examples:
    ///   veyron budget-status dev-budget -o json
    BudgetStatus {
        /// Budget name
        name: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Delete a budget (asks for --yes)
    BudgetDelete {
        /// Budget name
        name: String,

        /// Delete without the dry-run preview
        #[arg(long)]
        yes: bool,
    },

    /// Fire budget alerts for thresholds newly crossed this month (once per threshold)
    ///
    /// Alerts go to the server log until notification channels are wired in; run this from a scheduler.
    BudgetEvaluate {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Monthly run-rate per namespace, tenant or machine label (estimate from configured unit prices)
    ///
    /// Examples:
    ///   veyron chargeback
    ///   veyron chargeback --group-by tenant
    ///   veyron chargeback --group-by label:team -o json
    Chargeback {
        /// namespace, tenant or label:KEY
        #[arg(long, default_value = "namespace")]
        group_by: String,

        /// Limit to one namespace (default: all)
        #[arg(short, long)]
        namespace: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Rightsizing findings from measured utilisation (needs VEYRON_PROMETHEUS_URL on the server)
    ///
    /// Examples:
    ///   veyron cost-optimize
    ///   veyron cost-optimize web-1 --window-hours 72 -o json
    CostOptimize {
        /// Only findings for this VM
        vm: Option<String>,

        /// Only findings with medium or high confidence (CPU findings are always low)
        #[arg(long)]
        high_priority_only: bool,

        /// Utilisation window in hours
        #[arg(long, default_value = "168")]
        window_hours: u32,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Idle machines and orphaned volumes with their estimated monthly cost
    ///
    /// Orphaned volumes need no utilisation data; idle machines need VEYRON_PROMETHEUS_URL on the server.
    CostWaste {
        /// Only this kind: idle_vm or orphaned_volume
        #[arg(long)]
        waste_type: Option<String>,

        /// Minimum monthly waste to show
        #[arg(long, default_value = "0")]
        min_waste: f64,

        /// Utilisation window in hours
        #[arg(long, default_value = "168")]
        window_hours: u32,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Flat run-rate cost projection for a period (no history, so no trend)
    ///
    /// Examples:
    ///   veyron cost-forecast --period 90d --budget 5000
    CostForecast {
        /// Budget to compare the projected spend against (USD, above 0)
        #[arg(short, long)]
        budget: Option<f64>,

        /// Period: <N>d (7d, 30d, 90d, ...) or daily, weekly, monthly, yearly
        #[arg(short, long, default_value = "30d")]
        period: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== AUTOMATION & ORCHESTRATION ==========
    /// List automation rules (stored in the cluster; plan-only, nothing executes them)
    AutomationList {
        /// Show only enabled rules
        #[arg(long)]
        enabled_only: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Create automation rule (stored in the cluster; plan-only, nothing executes it)
    AutomationCreate {
        /// Rule name
        name: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Trigger type (manual, schedule, event)
        #[arg(short, long, default_value = "manual")]
        trigger: String,

        /// Cron expression, 5 fields (required with --trigger schedule)
        #[arg(long)]
        cron: Option<String>,

        /// Event type (required with --trigger event)
        #[arg(long)]
        event_type: Option<String>,

        /// Enable immediately
        #[arg(long)]
        enable: bool,
    },

    /// Show a stored automation rule
    AutomationGet {
        /// Rule ID or name
        rule: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Execute automation rule (not supported: fails, nothing is run)
    AutomationRun {
        /// Rule ID or name
        rule: String,
    },

    /// Delete a stored automation rule
    AutomationDelete {
        /// Rule name
        rule: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List the built-in workflow templates and the stored workflows (plan-only)
    WorkflowList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Store a workflow copied from a built-in template (plan-only, nothing runs it)
    WorkflowCreate {
        /// Workflow name
        name: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Template (vm-provisioning, disaster-recovery, maintenance); required
        #[arg(short, long)]
        template: Option<String>,
    },

    /// Show a stored workflow, or a built-in template of that name
    WorkflowGet {
        /// Workflow ID or name
        workflow: String,

        /// Output format (yaml, json)
        #[arg(short, long, default_value = "yaml")]
        output: String,
    },

    /// Execute workflow (not supported: prints the steps and fails)
    WorkflowRun {
        /// Workflow ID or name
        workflow: String,
    },

    /// Delete a stored workflow
    WorkflowDelete {
        /// Workflow name
        workflow: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List workflow executions (not supported: fails, none are recorded)
    WorkflowExecutions {
        /// Workflow ID or name (optional, shows all if not provided)
        workflow: Option<String>,

        /// Limit results
        #[arg(short, long, default_value = "10")]
        limit: usize,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List scheduled tasks (not supported: fails, points at real schedules)
    ScheduleList {
        /// Show only enabled tasks
        #[arg(long)]
        enabled_only: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Create scheduled task (not supported: fails, nothing would run it)
    ScheduleCreate {
        /// Task name
        name: String,

        /// Rule ID to execute
        #[arg(short, long)]
        rule: String,

        /// Schedule (hourly, daily, weekly, interval:3600)
        #[arg(short, long)]
        schedule: String,

        /// Enable immediately
        #[arg(long)]
        enable: bool,
    },

    // ========== OBSERVABILITY & ANALYTICS ==========
    /// Query logs (not implemented: fails)
    #[command(after_help = crate::handlers::observability::LOGS_HELP)]
    LogsQuery {
        /// Start time (RFC3339 format)
        #[arg(long)]
        start: Option<String>,

        /// End time (RFC3339 format)
        #[arg(long)]
        end: Option<String>,

        /// Log level filter (debug, info, warning, error, critical)
        #[arg(short, long)]
        level: Option<String>,

        /// Source filter
        #[arg(short, long)]
        source: Option<String>,

        /// Search text
        #[arg(long)]
        search: Option<String>,

        /// Limit results
        #[arg(long, default_value = "100")]
        limit: usize,
    },

    /// Show log statistics (not implemented: fails)
    #[command(after_help = crate::handlers::observability::LOGS_HELP)]
    LogsStats {
        /// Group by (level, source)
        #[arg(long, default_value = "level")]
        group_by: String,
    },

    /// Analyze log patterns (not implemented: fails)
    #[command(after_help = crate::handlers::observability::LOGS_HELP)]
    LogsPatterns {
        /// Minimum pattern count
        #[arg(long, default_value = "2")]
        min_count: usize,
    },

    /// Collect a VM's current metrics from Kairon (uses --namespace)
    #[command(after_help = crate::handlers::observability::METRICS_COLLECT_HELP)]
    MetricsCollect {
        /// VM name
        vm: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Query metrics (not implemented: fails)
    #[command(after_help = crate::handlers::observability::METRICS_QUERY_HELP)]
    MetricsQuery {
        /// Metric name
        name: String,

        /// Start time (RFC3339 format)
        #[arg(long)]
        start: Option<String>,

        /// End time (RFC3339 format)
        #[arg(long)]
        end: Option<String>,

        /// Aggregation (avg, sum, max, min, p50, p95, p99)
        #[arg(long, default_value = "avg")]
        aggregation: String,
    },

    /// Show current CPU per Machine from Kairon (uses --namespace)
    #[command(after_help = crate::handlers::observability::METRICS_SNAPSHOT_HELP)]
    MetricsSnapshot {
        /// Filter by VM
        #[arg(long)]
        vm: Option<String>,

        /// CPU threshold for highlighting
        #[arg(long, default_value = "80")]
        cpu_threshold: f64,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List alert rules stored in the cluster (not evaluated)
    #[command(after_help = crate::handlers::observability::ALERT_RULES_HELP)]
    AlertsList {
        /// Show only enabled rules
        #[arg(long)]
        enabled_only: bool,

        /// Filter by severity (info, warning, critical)
        #[arg(long)]
        severity: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Create an alert rule in the cluster (stored, not evaluated)
    #[command(after_help = crate::handlers::observability::ALERT_RULES_HELP)]
    AlertsCreate {
        /// Rule name
        name: String,

        /// Alert severity (info, warning, critical)
        #[arg(long)]
        severity: String,

        /// Metric name
        #[arg(long)]
        metric: String,

        /// Threshold operator (gt, lt, eq, gte, lte)
        #[arg(long)]
        operator: String,

        /// Threshold value
        #[arg(long)]
        threshold: f64,

        /// Duration in minutes
        #[arg(long, default_value = "5")]
        duration: i64,
    },

    /// Show alerts that are firing (the same as the console Alerts page)
    AlertsActive {
        /// Filter by severity
        #[arg(long)]
        severity: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Resolve an alert the way the console does (uses --namespace)
    #[command(after_help = crate::handlers::observability::ALERTS_RESOLVE_HELP)]
    AlertsResolve {
        /// Alert ID
        alert_id: String,
    },

    /// Generate insights (not implemented: fails)
    #[command(after_help = crate::handlers::observability::INSIGHTS_HELP)]
    InsightsGenerate {
        /// VM name (optional, analyzes all VMs if not provided)
        vm: Option<String>,

        /// Insight type (performance, cost, security, availability, capacity)
        #[arg(long)]
        insight_type: Option<String>,

        /// Minimum severity (low, medium, high)
        #[arg(long, default_value = "low")]
        min_severity: String,
    },

    /// Show recommendations derived from Machine specs (uses --namespace)
    #[command(after_help = crate::handlers::observability::RECOMMENDATIONS_HELP)]
    Recommendations {
        /// Category (cost, performance, security, reliability, sustainability)
        #[arg(long)]
        category: Option<String>,

        /// Minimum priority (low, medium, high)
        #[arg(long, default_value = "low")]
        min_priority: String,

        /// Show estimated savings
        #[arg(long)]
        with_savings: bool,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Analyze trends (not implemented: fails)
    #[command(after_help = crate::handlers::observability::TRENDS_HELP)]
    TrendsAnalyze {
        /// Metric name
        metric: String,

        /// Time window in hours
        #[arg(long, default_value = "24")]
        window: i64,

        /// Significance threshold percentage
        #[arg(long, default_value = "10")]
        threshold: f64,
    },

    /// Check system health (non-zero exit unless Healthy)
    #[command(after_help = crate::handlers::observability::HEALTH_HELP)]
    HealthCheck {
        /// Component filter (optional)
        component: Option<String>,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== MULTI-TENANCY & RBAC ==========
    /// List tenants (stored in the cluster, shown in the console)
    TenantsList {
        /// Show only active tenants
        #[arg(long)]
        active_only: bool,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = ListFormat::Table)]
        output: ListFormat,
    },

    /// Create a tenant: stores the record and, unless --no-namespace, creates namespace tenant-<name> with a ResourceQuota
    TenantsCreate {
        /// Tenant name
        name: String,

        /// Owner user ID
        #[arg(short, long)]
        owner: String,

        /// Contact email
        #[arg(short, long)]
        email: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Not supported: the namespace is always tenant-<name>
        #[arg(long)]
        namespace: Option<String>,

        /// CPU limit for the tenant's ResourceQuota
        #[arg(long, default_value = "20")]
        cpu: String,

        /// Memory limit for the tenant's ResourceQuota
        #[arg(long, default_value = "64Gi")]
        memory: String,

        /// Machine count limit for the tenant's ResourceQuota
        #[arg(long, default_value_t = 50)]
        max_vms: u32,

        /// Store the tenant record only: create no namespace and no quota
        #[arg(long)]
        no_namespace: bool,
    },

    /// Show tenant details
    TenantsShow {
        /// Tenant ID or name
        tenant: String,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = RecordFormat::Yaml)]
        output: RecordFormat,
    },

    /// Delete a tenant record (its namespace and quota are left in place)
    TenantsDelete {
        /// Tenant ID
        tenant: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List console accounts (the ones the console's Users page manages; pass --namespace <namespace Veyron runs in>)
    UsersList {
        /// Show only active users
        #[arg(long)]
        active_only: bool,

        /// Filter by group
        #[arg(short, long)]
        group: Option<String>,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = ListFormat::Table)]
        output: ListFormat,
    },

    /// Create a console account (asks for the password)
    UsersCreate {
        /// Username
        username: String,

        /// Display name (kept as the account's name)
        #[arg(short, long)]
        email: Option<String>,

        /// Role: readonly (default), write or admin
        #[arg(short, long)]
        role: Option<String>,

        /// Add to group (must exist; see groups-create)
        #[arg(short, long)]
        group: Option<String>,
    },

    /// Change a console account's role (takes effect at its next sign-in)
    UsersAssignRole {
        /// User ID or username
        user: String,

        /// Role to assign
        role: String,

        /// Scope (cluster or namespace:NAME)
        #[arg(short, long, default_value = "cluster")]
        scope: String,
    },

    /// Delete a console account (refuses the last admin)
    UsersDelete {
        /// Username
        user: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List the roles the server enforces (readonly, write, admin; there are no custom roles)
    RolesList {
        /// Show only built-in roles
        #[arg(long)]
        builtin: bool,

        /// Show only custom roles
        #[arg(long)]
        custom: bool,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = ListFormat::Table)]
        output: ListFormat,
    },

    /// Show one of the three roles
    RolesShow {
        /// Role name
        role: String,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = RecordFormat::Yaml)]
        output: RecordFormat,
    },

    /// Create custom role (not supported: fails, the server has only three roles)
    RolesCreate {
        /// Role name
        name: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Permissions (comma-separated, e.g. vm:create,vm:view)
        #[arg(short, long)]
        permissions: String,
    },

    /// List Kubernetes ResourceQuotas (all namespaces unless --namespace is given)
    QuotasList {
        /// Filter by namespace
        #[arg(short, long)]
        namespace: Option<String>,

        /// Show only exceeded quotas
        #[arg(long)]
        exceeded: bool,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = ListFormat::Table)]
        output: ListFormat,
    },

    /// Create resource quota
    QuotasCreate {
        /// Quota name
        name: String,

        /// Namespace
        #[arg(short, long)]
        namespace: String,

        /// Preset: small, medium or large (applies CPU, memory, storage and VM count; 'unlimited' is refused)
        #[arg(short, long, default_value = "medium")]
        preset: String,
    },

    /// Show a Kubernetes ResourceQuota in the current namespace
    QuotasShow {
        /// Quota ID or name
        quota: String,

        /// Show utilization
        #[arg(long)]
        utilization: bool,

        /// Output format
        #[arg(short, long, value_enum, default_value_t = RecordFormat::Yaml)]
        output: RecordFormat,
    },

    /// Delete a Kubernetes ResourceQuota
    QuotasDelete {
        /// Quota name
        quota: String,

        /// Namespace
        #[arg(short, long)]
        namespace: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List groups of console accounts (stored in the cluster)
    GroupsList {
        /// Output format
        #[arg(short, long, value_enum, default_value_t = ListFormat::Table)]
        output: ListFormat,
    },

    /// Create a group (its role is recorded, not applied to members' access)
    GroupsCreate {
        /// Group name
        name: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Role to record on the group: readonly, write or admin
        #[arg(short, long)]
        role: Option<String>,
    },

    /// Add a console account to a group
    GroupsAddUser {
        /// Group ID or name
        group: String,

        /// User ID or username
        user: String,
    },

    /// Remove a console account from a group
    GroupsRemoveUser {
        /// Group name
        group: String,

        /// Username
        user: String,
    },

    /// Delete a group (its members' accounts are not touched)
    GroupsDelete {
        /// Group name
        group: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Upload tenants, groups and automation rules that older versions kept in ~/.local/share/veyron to the cluster, then rename those files
    MigrateLocalState {
        /// Show what would be uploaded and kept; change nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// Bridge a stdio MCP client (Claude Desktop, Cursor) to a Veyron API's /mcp endpoint
    Mcp {
        /// Veyron API base URL (or VEYRON_URL)
        #[arg(long, env = "VEYRON_URL", default_value = "https://127.0.0.1:5151")]
        url: String,

        /// API key (or VEYRON_API_KEY)
        #[arg(long, env = "VEYRON_API_KEY", hide_env_values = true)]
        api_key: Option<String>,

        /// Accept a self-signed TLS certificate
        #[arg(long)]
        insecure: bool,
    },

    // ========== DEVELOPER EXPERIENCE & TOOLING ==========
    /// Check this machine's configuration for api-serve (offline; complements `doctor`, which checks the cluster)
    Preflight {
        /// Output format
        #[arg(short, long, default_value = "text", value_parser = ["text", "json"])]
        output: String,

        /// Exit non-zero on warnings too (for CI / pre-deploy gates)
        #[arg(long)]
        strict: bool,

        /// TLS certificate path to check (defaults to the config file's api.tls_cert)
        #[arg(long)]
        tls_cert: Option<String>,

        /// TLS key path to check (defaults to the config file's api.tls_key)
        #[arg(long)]
        tls_key: Option<String>,

        /// Global API rate limit, requests per minute, to check (defaults to the config file's api.rate_limit)
        #[arg(long)]
        rate_limit: Option<u32>,
    },

    /// Generate shell completions
    Completions {
        /// Shell type (bash, zsh, fish, powershell, elvish)
        shell: String,

        /// Output file (defaults to stdout)
        #[arg(short, long, conflicts_with = "install")]
        output: Option<String>,

        /// Print install instructions instead of the script
        #[arg(long)]
        install: bool,
    },

    /// Save a VM configuration as a reusable template
    ConfigSave {
        /// Template name
        name: String,

        /// Path to configuration file
        #[arg(short, long)]
        file: String,

        /// Description
        #[arg(short, long)]
        description: Option<String>,

        /// Category (dev, test, staging, prod, db, web, cicd, ml; other values are rejected)
        #[arg(short, long, default_value = "dev")]
        category: String,

        /// Tags (comma-separated)
        #[arg(short, long)]
        tags: Option<String>,
    },

    /// Load a saved configuration template
    ConfigLoad {
        /// Template name
        name: String,

        /// Output file (defaults to stdout)
        #[arg(short, long)]
        output: Option<String>,

        /// Output format
        #[arg(short, long, default_value = "yaml", value_parser = ["yaml", "json"])]
        format: String,
    },

    /// List saved configuration templates
    ConfigList {
        /// Filter by category
        #[arg(short, long)]
        category: Option<String>,

        /// Filter by tag
        #[arg(short, long)]
        tag: Option<String>,

        /// Sort by
        #[arg(long, default_value = "name", value_parser = ["name", "usage", "created"])]
        sort_by: String,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Delete a saved configuration template
    ConfigDelete {
        /// Template name
        name: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Compare two VM configurations
    Diff {
        /// First configuration file
        source: String,

        /// Second configuration file
        target: String,

        /// Show unchanged fields
        #[arg(long)]
        show_unchanged: bool,

        /// Output format
        #[arg(short, long, default_value = "text", value_parser = ["text", "yaml", "json"])]
        output: String,

        /// Exit with status 1 when the files differ
        #[arg(long)]
        exit_code: bool,
    },

    /// Initialize a new veyron project
    Init {
        /// Project name
        name: String,

        /// Project type (basic, development|dev, production|prod, microservices|micro, data-pipeline)
        #[arg(short, long, default_value = "basic")]
        project_type: String,

        /// Target directory
        #[arg(short, long)]
        directory: Option<String>,

        /// Default namespace
        #[arg(long)]
        namespace: Option<String>,

        /// Skip example files
        #[arg(long)]
        no_examples: bool,

        /// Include CI/CD configuration (not implemented yet; fails)
        #[arg(long)]
        ci: bool,

        /// Skip git initialization
        #[arg(long)]
        no_git: bool,

        /// Overwrite existing files
        #[arg(long)]
        force: bool,
    },

    /// Print the veyron version
    Version,

    /// Show environment and version information
    Info {
        /// Show detailed information
        #[arg(short, long)]
        detailed: bool,

        /// Run diagnostics
        #[arg(long)]
        diagnostics: bool,

        /// Output format
        #[arg(short, long, default_value = "text", value_parser = ["text", "yaml", "json"])]
        output: String,
    },

    // ========== API & REST INTERFACE ==========
    /// Start the REST API server
    ApiServe {
        /// Port to listen on
        #[arg(short, long)]
        port: Option<u16>,

        /// Host to bind to
        #[arg(long)]
        host: Option<String>,

        /// Enable TLS
        #[arg(long)]
        tls: bool,

        /// TLS certificate path
        #[arg(long)]
        tls_cert: Option<String>,

        /// TLS key path
        #[arg(long)]
        tls_key: Option<String>,

        /// Only `api-key` is implemented (the server always authenticates with
        /// VEYRON_API_KEY / VEYRON_API_KEYS and dashboard login); other values are rejected
        #[arg(long)]
        auth: Option<String>,

        /// Rate limit (requests per minute, 0 to disable)
        #[arg(long)]
        rate_limit: Option<u32>,
    },

    /// Check the API server at the configured host/port (GET /api/v1/health); non-zero if down
    ApiStatus {
        /// Output format
        #[arg(short, long, default_value = "text", value_parser = ["text", "yaml", "json"])]
        output: String,
    },

    /// List the core API routes (a curated catalogue, not every route the server serves)
    ApiRoutes {
        /// Filter by HTTP method (GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS; any case)
        #[arg(short, long)]
        method: Option<String>,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Generate an OpenAPI specification of the core API routes
    ApiSpec {
        /// Output format
        #[arg(short, long, default_value = "yaml", value_parser = ["yaml", "json"])]
        format: String,

        /// Output file (defaults to stdout; an existing file is only replaced with --force)
        #[arg(short, long)]
        output: Option<String>,

        /// Overwrite the output file if it exists
        #[arg(long)]
        force: bool,
    },

    /// List API keys: environment keys and the persistent key store (never the secret)
    ApiKeyList {
        /// Hide revoked and expired stored keys
        #[arg(long)]
        active_only: bool,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create a persistent API key (printed once; needs cluster access and the server's pepper)
    ApiKeyCreate {
        /// Key name
        name: String,

        /// Permissions (comma-separated: read, write, admin)
        #[arg(short, long, default_value = "read")]
        permissions: String,

        /// Not supported; kept for compatibility and rejected if given
        #[arg(long)]
        rate_limit: Option<u32>,

        /// Expire the key after this many days (default: never)
        #[arg(long, visible_alias = "expires")]
        expires_in_days: Option<u32>,

        /// Restrict the key to these namespaces (comma-separated; default: unrestricted)
        #[arg(long, visible_alias = "namespace-scope")]
        scopes: Option<String>,

        /// Restrict the key to these route groups (comma-separated: vms:read, vms:write,
        /// backups, network, storage, costs; default: unrestricted)
        #[arg(long, visible_alias = "scope")]
        route_groups: Option<String>,
    },

    /// List active console sessions: who, when and from where (never a token)
    Sessions {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },

    /// Revoke console sessions: one id, all of one user's (--user), or all (--all; dry run
    /// unless --confirm carries the plan hash). Revoked sessions are rejected at once.
    SessionRevoke {
        /// Session id (from `sessions`)
        id: Option<String>,

        /// Revoke every session of this user
        #[arg(long)]
        user: Option<String>,

        /// Emergency: revoke every session (prints a plan hash unless --confirm is given)
        #[arg(long)]
        all: bool,

        /// The plan hash printed by `session-revoke --all`
        #[arg(long)]
        confirm: Option<String>,
    },

    /// SCIM provisioning token: status, rotate (prints the new token once) or revoke. It is
    /// accepted on /scim/v2 only.
    ScimToken {
        /// What to do
        #[arg(default_value = "status", value_parser = ["status", "rotate", "revoke"])]
        action: String,

        /// Confirm replacing or revoking an existing token
        #[arg(short, long)]
        yes: bool,
    },

    /// Verify the tamper-evident hash chain of the stored audit log (exits non-zero if broken)
    AuditVerify {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },

    /// Revoke a persistent API key
    ApiKeyDelete {
        /// Key ID or name (stored keys only)
        key: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Machine groups: bulk start, stop, restart, snapshot, delete; machine compare
    #[command(flatten)]
    Mgroup(mgroup::MgroupCommands),

    /// Patch Center (plan-only) and the upgrade pre-check
    #[command(flatten)]
    Patch(patch::PatchCommands),

    /// Content library (signed bundles imported as drafts), git template sources
    #[command(flatten)]
    Content(content_library::ContentCommands),

    /// Disaster recovery plans: RPO/RTO targets, readiness, restore tests, runbooks
    #[command(flatten)]
    Dr(dr::DrCommands),

    /// PCI DSS, HIPAA and SOC 2 technical-controls checks, reports and waivers (not an audit)
    #[command(flatten)]
    ComplianceFw(compliance_fw::ComplianceFwCommands),
    /// SLA availability from the Time Machine recording and the public status page builder
    #[command(flatten)]
    Sla(sla::SlaCommands),

    /// Multi-hypervisor discovery: sources, scan, plan, migrate (fake-tested)
    #[command(flatten)]
    Discovery(discovery::DiscoveryCommands),

    /// Notification channels (SMTP, Slack, Teams, PagerDuty, webhook), alert tests
    #[command(flatten)]
    Notify(notify::NotifyCommands),

    /// Machine leases (stopped when the time runs out) and the machine health score
    #[command(flatten)]
    Lease(lease::LeaseCommands),

    /// Time Machine: what the cluster looked like at a moment and what changed since
    #[command(flatten)]
    Timeline(timeline::TimelineCommands),

    /// Failover headroom (lose-a-node what-if) and the VM protection report
    #[command(flatten)]
    Failover(failover::FailoverCommands),

    /// DRS-style balancer: node load, suggested moves, optional automation
    #[command(flatten)]
    Balancer(balancer::BalancerCommands),
    /// VM autoscaler policies for MachineSets and Machines (dry-run by default)
    #[command(flatten)]
    Autoscale(autoscale::AutoscaleCommands),
    /// Batch live migration: dry run, plan-hash confirmation, concurrency limit, abort
    #[command(flatten)]
    MigrateBatch(migrate_batch::MigrateBatchCommands),
    /// Export and restore Veyron configuration (encrypted when it includes Secrets)
    #[command(flatten)]
    StateBackup(state_backup::StateBackupCommands),
    /// Manual node fencing: ordered restart plan, plan hash, typed confirmation, unfence
    #[command(flatten)]
    Fencing(fencing::FencingCommands),
    /// Change approvals (file, approve, reject, execute) and maintenance windows
    #[command(flatten)]
    Change(change::ChangeCommands),
    /// Closed-loop remediation with a kill switch (off by default; mock-only)
    #[command(flatten)]
    Remediation(remediation::RemediationCommands),
    /// Guided restore into a new Machine: preview, confirm with the hash, follow, abort
    #[command(flatten)]
    RestoreGuide(restore_guide::RestoreGuideCommands),
    /// Who has a second factor (TOTP) and the MFA policy; applies to console sign-in (pass --namespace <namespace Veyron runs in>)
    MfaStatus,
    /// Remove a user's second factor (lost authenticator). Dry run unless --apply --confirm <user>
    MfaReset {
        /// Console username
        user: String,
        /// Actually reset (without it this only shows what would happen)
        #[arg(long)]
        apply: bool,
        /// Type the username again to confirm
        #[arg(long)]
        confirm: Option<String>,
    },

    /// List webhook registrations (the same ones `GET /api/v1/webhooks` returns)
    WebhookList {
        /// Show only active webhooks
        #[arg(long)]
        active_only: bool,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Register a webhook in the cluster (stored as a ConfigMap, plus a Secret for the signing key)
    #[command(after_help = "\
EVENTS: vm.created vm.deleted vm.started vm.stopped vm.restarted vm.failed vm.health_changed
        snapshot.created snapshot.restored backup.completed backup.failed
        migration.started migration.completed import.phase_changed alert.triggered alert.resolved
        Also `*` (everything) or `<group>.*` such as `vm.*`. Unknown names are rejected.
URL:    must be https:// (http is rejected) and must not point at a private address.
SECRET: used for HMAC-SHA256 signing. If --secret is omitted one is generated and printed once.
EXAMPLE:
  veyron webhook-create ci-notify --url https://hooks.example.com/veyron --events vm.created,vm.failed")]
    WebhookCreate {
        /// Webhook name
        name: String,

        /// Webhook URL
        #[arg(short, long)]
        url: String,

        /// Events to subscribe to, comma-separated (see the list below)
        #[arg(short, long)]
        events: String,

        /// HMAC signing secret (generated and printed once if omitted)
        #[arg(short, long)]
        secret: Option<String>,
    },

    /// Delete a webhook
    WebhookDelete {
        /// Webhook ID or name
        webhook: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List Kubernetes events (newest first; the cluster keeps them for about an hour)
    EventList {
        /// Filter by VM name
        #[arg(long)]
        vm: Option<String>,

        /// Maximum number of events to show
        #[arg(short, long, default_value = "20")]
        limit: usize,

        /// Output format (`text` is the same as `table`)
        #[arg(short, long, default_value = "table", value_parser = ["table", "text", "yaml", "json"])]
        output: String,
    },

    /// The latest Kubernetes events: the same as `event-list --limit 10` without the VM filter
    EventRecent {
        /// Maximum number of events to show
        #[arg(short, long, default_value = "10")]
        limit: usize,

        /// Output format (`text` is the same as `table`)
        #[arg(short, long, default_value = "table", value_parser = ["table", "text", "yaml", "json"])]
        output: String,
    },

    /// Launch interactive TUI
    Tui {
        /// Disable splash screen
        #[arg(long)]
        no_splash: bool,

        /// Theme (light, dark)
        #[arg(long)]
        theme: Option<String>,

        /// Use basic TUI mode (without dialogs, menus, notifications)
        #[arg(long)]
        basic: bool,
    },

    /// Show current configuration
    #[command(name = "config-show", visible_alias = "config")]
    ConfigShow {
        /// Show config file path only
        #[arg(long)]
        path: bool,
    },

    /// Initialize default configuration file
    #[command(name = "config-init")]
    ConfigInit {
        /// Overwrite existing config file
        #[arg(long)]
        force: bool,
    },

    /// List all commands grouped by category
    #[command(name = "commands")]
    CommandList,

    /// Diagnose environment and connectivity
    #[command(name = "doctor", visible_alias = "doc")]
    Doctor {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// AI copilot — VM doctor, scheduling, YAML, error explain (v1)
    #[command(name = "ai", visible_alias = "copilot")]
    Ai {
        #[command(subcommand)]
        action: Option<AiCommands>,
        /// Natural-language question when no subcommand is used
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        query: Vec<String>,
    },

    /// Dashboard login accounts — create, list, delete, reset password
    #[command(name = "auth-user")]
    AuthUser {
        #[command(subcommand)]
        command: AuthUserCommands,
    },

    // ========== GITOPS ==========
    /// Export the VMs of the selected namespace (`--namespace all` for every namespace) as VeyronVM manifests, one file per VM
    #[command(
        name = "gitops-export",
        override_usage = "veyron gitops-export [-d DIRECTORY]"
    )]
    GitopsExport {
        /// Output directory for YAML manifests
        #[arg(short, long, default_value = ".")]
        directory: String,
    },

    // ========== OPERATOR CRD MANAGEMENT (veyron.io/v1alpha1) ==========
    /// List VeyronVM resources (a Veyron-level VM definition). Status columns come from the Veyron operator, which was removed, so they may be empty or stale
    #[command(name = "vrvm-list")]
    VrvmList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Get a VeyronVM resource (a Veyron-level VM definition). Status comes from the removed Veyron operator and may be empty or stale
    #[command(name = "vrvm-get")]
    VrvmGet {
        /// VM name
        name: String,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// (operator removed; only --dry-run works) Render a VeyronVM manifest; nothing is created
    #[command(name = "vrvm-create", hide = true)]
    VrvmCreate {
        /// VM name
        name: String,

        /// OS template (e.g. ubuntu-22.04, fedora-41, windows-11)
        #[arg(short, long)]
        template: Option<String>,

        /// CPU cores
        #[arg(long, default_value = "2")]
        cpus: u32,

        /// Memory (e.g. 4Gi, 8Gi, 16Gi)
        #[arg(long, default_value = "4Gi")]
        memory: String,

        /// Disk specification (repeatable). Format: name=X,size=Y,source=Z[,image=I][,boot=N][,bus=B]
        /// Sources: blank, containerDisk, pvc, dataVolume
        /// Examples:
        ///   --disk name=root,size=20Gi,source=containerDisk,image=quay.io/containerdisks/ubuntu:22.04,boot=1
        ///   --disk name=data,size=50Gi,source=blank
        ///   --disk name=existing,source=pvc,pvc=my-pvc
        #[arg(long, num_args = 1)]
        disk: Vec<String>,

        /// Attach CDROM from container disk image
        #[arg(long)]
        cdrom: Option<String>,

        /// Network interface (repeatable). Format: type=X[,name=Y]
        /// Types: pod (default), multus, bridge, sriov
        /// Examples:
        ///   --network type=pod
        ///   --network type=multus,name=br-net
        ///   --network type=sriov,name=sriov-net1
        #[arg(long, num_args = 1)]
        network: Vec<String>,

        /// Path to cloud-init user-data file
        #[arg(long)]
        cloud_init: Option<String>,

        /// Firmware type: bios or efi
        #[arg(long)]
        firmware: Option<String>,

        /// Enable UEFI Secure Boot (implies --firmware efi)
        #[arg(long)]
        secure_boot: bool,

        /// Enable TPM 2.0
        #[arg(long)]
        tpm: bool,

        /// Disable virtio-rng (enabled by default)
        #[arg(long)]
        no_rng: bool,

        /// Do not apply internet egress policy (operator reconciles when enabled)
        #[arg(long)]
        no_internet: bool,

        /// Attach GPUs: a count ("2"), a device-plugin resource
        /// ("nvidia.com/gpu"), or "RESOURCE:COUNT". Passthrough GPU VMs can
        /// never live-migrate.
        #[arg(long)]
        gpu: Option<String>,

        /// Machine type (e.g. q35)
        #[arg(long)]
        machine_type: Option<String>,

        /// Eviction strategy (LiveMigrate, LiveMigrateIfPossible)
        #[arg(long)]
        eviction_strategy: Option<String>,

        /// Labels (repeatable, format: key=value)
        #[arg(short, long, num_args = 1)]
        label: Vec<String>,

        /// Load the full VeyronVMSpec from a YAML file (NAME still names the object; hardware flags are not allowed with it)
        #[arg(
            short,
            long,
            conflicts_with_all = [
                "template", "disk", "cdrom", "network", "cloud_init", "firmware",
                "secure_boot", "tpm", "no_rng", "no_internet", "gpu", "machine_type",
                "eviction_strategy", "label", "start", "cpus", "memory"
            ]
        )]
        from_file: Option<String>,

        /// Print the YAML (required: creating is not available)
        #[arg(long)]
        dry_run: bool,

        /// Start VM after creation
        #[arg(long)]
        start: bool,
    },

    /// (operator removed; only --dry-run works) Diff a VeyronVM manifest file against the live object; nothing is applied
    #[command(name = "vrvm-apply", hide = true)]
    VrvmApply {
        /// Path to YAML manifest file
        #[arg(short, long)]
        file: String,

        /// Diff the file against the live object (required: applying is not available)
        #[arg(long)]
        dry_run: bool,
    },

    /// Delete a VeyronVM resource (asks for confirmation unless --yes)
    #[command(name = "vrvm-delete")]
    VrvmDelete {
        /// VM name
        name: String,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// List VeyronBlueprint resources (a named, ordered set of VMs to deploy together). Status comes from the removed Veyron operator and may be empty
    #[command(name = "vrbp-list")]
    VrbpList {
        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Get a VeyronBlueprint resource (a named, ordered set of VMs to deploy together). Status comes from the removed Veyron operator and may be empty
    #[command(name = "vrbp-get")]
    VrbpGet {
        /// Blueprint name
        name: String,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Delete a VeyronBlueprint custom resource
    #[command(
        name = "vrbp-delete",
        after_help = "Asks first. When stdin is not a terminal, --yes is required.\n\nExamples:\n  veyron vrbp-delete NAME\n  veyron vrbp-delete NAME --yes       # no prompt (scripts)\n  veyron vrbp-delete NAME --dry-run   # preview only"
    )]
    VrbpDelete {
        /// Blueprint name
        name: String,
        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// List VeyronPolicy resources (compliance rules evaluated against VMs). Violation counts come from the removed Veyron operator and may be empty
    #[command(name = "vrpol-list")]
    VrpolList {
        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Get a VeyronPolicy resource (compliance rules evaluated against VMs). Status comes from the removed Veyron operator and may be empty
    #[command(name = "vrpol-get")]
    VrpolGet {
        /// Policy name
        name: String,

        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Delete a VeyronPolicy custom resource
    #[command(
        name = "vrpol-delete",
        after_help = "Asks first. When stdin is not a terminal, --yes is required.\n\nExamples:\n  veyron vrpol-delete NAME\n  veyron vrpol-delete NAME --yes       # no prompt (scripts)\n  veyron vrpol-delete NAME --dry-run   # preview only"
    )]
    VrpolDelete {
        /// Policy name
        name: String,
        /// Skip the confirmation prompt (required when stdin is not a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Print what would change and apply nothing
        #[arg(long)]
        dry_run: bool,
    },

    /// List VeyronInsight resources (a recorded finding or recommendation about a VM). State is written by the removed Veyron operator and may be empty
    #[command(name = "vrin-list")]
    VrinList {
        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List VeyronAction resources (a remediation proposed for a VM that needs approval). Phase comes from the removed Veyron operator and may be empty
    #[command(name = "vract-list")]
    VractList {
        /// Output format (table, json, yaml)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// (not available: operator removed) Always fails; no VeyronAction is approved
    #[command(name = "vract-approve", hide = true)]
    VractApprove {
        /// Action name
        name: String,
    },

    // ========== GITOPS (EXTENDED) ==========
    /// Compare exported VeyronVM manifests with the live VMs, field by field (selected namespace, or `--namespace all`)
    #[command(name = "gitops-diff")]
    GitopsDiff {
        /// Directory containing manifests
        #[arg(short, long, default_value = ".")]
        directory: String,

        /// Exit non-zero when any drift is found (for CI)
        #[arg(long)]
        exit_code: bool,
    },

    /// Count VMs in the namespace and YAML files in ., deploy/, manifests/, gitops/ (no Argo CD or Flux detection)
    #[command(name = "gitops-status")]
    GitopsStatus,

    // ========== MULTI-CLUSTER ==========
    /// List clusters saved by clusters-discover
    #[command(name = "clusters-list")]
    ClustersList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// Read kubeconfig contexts and save them for clusters-list (no cluster is contacted)
    #[command(name = "clusters-discover")]
    ClustersDiscover,

    // ========== EVENTS & NODES (TOP-LEVEL) ==========
    /// List Kubernetes events
    #[command(name = "events")]
    EventsList {
        /// Limit number of events
        #[arg(short, long, default_value = "50")]
        limit: usize,

        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List Kubernetes nodes
    #[command(name = "nodes")]
    NodesList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    /// List pods in the namespace
    #[command(name = "pods")]
    PodsList {
        /// Output format (table, yaml, json)
        #[arg(short, long, default_value = "table")]
        output: String,
    },

    // ========== NATURAL LANGUAGE SEARCH ==========
    /// Search VMs using natural language queries
    #[command(name = "search")]
    #[command(
        after_help = "Examples:\n  veyron search running vms on node worker-1 sort by cpu top 5\n  veyron search stopped vms in production\n  veyron search ubuntu vms -A -o json\n\nA query that cannot be applied (cpu/memory usage, tags) is an error, not an unfiltered list."
    )]
    Search {
        /// Natural language query (e.g., "running vms on node worker-1 sort by cpu")
        #[arg(required = true)]
        query: Vec<String>,

        /// Search every namespace (a query that names a namespace already does)
        #[arg(short = 'A', long)]
        all_namespaces: bool,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json", "yaml"])]
        output: String,
    },

    // ========== AI TROUBLESHOOT ==========
    /// Run rule-based checks on a VM (phase, placement, conditions, warning events)
    #[command(name = "troubleshoot")]
    Troubleshoot {
        /// VM name to troubleshoot
        name: String,
    },

    // ========== CAPACITY & PLACEMENT ==========
    /// Show node capacity against the requested sizes of running VMs (not live usage)
    #[command(name = "capacity")]
    Capacity {
        /// Show detailed per-node breakdown
        #[arg(long)]
        detailed: bool,

        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "json", "yaml"])]
        output: String,
    },

    /// Rank nodes for a VM by free allocatable CPU/memory (static, not live usage)
    #[command(name = "placement")]
    Placement {
        /// VM name to find placement for
        name: String,

        /// Placement strategy: leastloaded (most free CPU), spread (fewest running VMs),
        /// binpack (tightest fit)
        #[arg(long, default_value = "leastloaded", value_parser = ["spread", "binpack", "leastloaded"])]
        strategy: String,
    },

    /// List VMs in JSON Lines format (for scripting)
    #[command(name = "list-json")]
    ListJson,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        // The Commands enum has 146 variants, requiring a larger stack in debug mode.
        // Run parsing in a thread with 16MB stack to avoid stack overflow.
        let args_owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || Cli::try_parse_from(args_owned))
            .expect("Failed to spawn parse thread")
            .join()
            .expect("Parse thread panicked")
    }

    #[test]
    fn yes_and_dry_run_flags_parse() {
        for args in [
            &["veyron", "backup-restore", "b", "--yes", "--dry-run"][..],
            &["veyron", "snapshot-restore", "s", "--in-place", "-y"][..],
            &[
                "veyron",
                "volume-remove",
                "vm",
                "--volume-name",
                "v",
                "--yes",
            ][..],
            &["veyron", "vrbp-delete", "x", "--yes"][..],
            &["veyron", "vrpol-delete", "x", "--dry-run"][..],
            &["veyron", "resize", "vm", "--cpus", "2", "--dry-run"][..],
            &["veyron", "hotplug", "vm", "--sockets", "2", "--dry-run"][..],
            &["veyron", "run-strategy", "vm", "Manual", "--dry-run"][..],
            &[
                "veyron",
                "volume-add",
                "vm",
                "--volume-name",
                "v",
                "--pvc",
                "p",
                "--dry-run",
            ][..],
        ] {
            parse(args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
        // routine commands stay prompt-free
        assert!(parse(&["veyron", "stop", "vm", "--yes"]).is_err());
    }

    #[test]
    fn test_create_command() {
        let cli = parse(&["veyron", "create", "my-vm", "--template", "ubuntu"]).unwrap();
        match *cli.command {
            Commands::Create { name, template, .. } => {
                assert_eq!(name, "my-vm");
                assert_eq!(template, Some("ubuntu".to_string()));
            }
            _ => panic!("Expected Create command"),
        }
    }

    #[test]
    fn test_create_with_resources() {
        let cli = parse(&[
            "veyron",
            "create",
            "test-vm",
            "--template",
            "fedora",
            "--cpus",
            "4",
            "--memory",
            "8Gi",
            "--disk-size",
            "100Gi",
        ])
        .unwrap();
        match *cli.command {
            Commands::Create {
                name,
                cpus,
                memory,
                disk_size,
                ..
            } => {
                assert_eq!(name, "test-vm");
                assert_eq!(cpus, Some(4));
                assert_eq!(memory, Some("8Gi".to_string()));
                assert_eq!(disk_size, Some("100Gi".to_string()));
            }
            _ => panic!("Expected Create command"),
        }
    }

    #[test]
    fn test_create_dry_run() {
        let cli = parse(&[
            "veyron",
            "create",
            "my-vm",
            "--template",
            "ubuntu",
            "--dry-run",
        ])
        .unwrap();
        match *cli.command {
            Commands::Create { dry_run, .. } => assert!(dry_run),
            _ => panic!("Expected Create command"),
        }
    }

    #[test]
    fn test_list_command() {
        let cli = parse(&["veyron", "list"]).unwrap();
        match *cli.command {
            Commands::List {
                all_namespaces,
                output,
            } => {
                assert!(!all_namespaces);
                assert_eq!(output, "table");
            }
            _ => panic!("Expected List command"),
        }
    }

    #[test]
    fn test_list_all_namespaces() {
        let cli = parse(&["veyron", "list", "-A"]).unwrap();
        match *cli.command {
            Commands::List { all_namespaces, .. } => assert!(all_namespaces),
            _ => panic!("Expected List command"),
        }
    }

    #[test]
    fn test_get_command() {
        let cli = parse(&["veyron", "get", "my-vm"]).unwrap();
        match *cli.command {
            Commands::Get { name, .. } => assert_eq!(name, "my-vm"),
            _ => panic!("Expected Get command"),
        }
    }

    #[test]
    fn test_delete_command() {
        let cli = parse(&["veyron", "delete", "my-vm", "--yes"]).unwrap();
        match *cli.command {
            Commands::Delete { name, yes } => {
                assert_eq!(name, "my-vm");
                assert!(yes);
            }
            _ => panic!("Expected Delete command"),
        }
    }

    #[test]
    fn test_start_stop_restart() {
        let cli = parse(&["veyron", "start", "vm1"]).unwrap();
        assert!(matches!(*cli.command, Commands::Start { name } if name == "vm1"));

        let cli = parse(&["veyron", "stop", "vm1"]).unwrap();
        assert!(matches!(*cli.command, Commands::Stop { name } if name == "vm1"));

        let cli = parse(&["veyron", "restart", "vm1"]).unwrap();
        assert!(matches!(*cli.command, Commands::Restart { name } if name == "vm1"));
    }

    #[test]
    fn test_pause_unpause() {
        let cli = parse(&["veyron", "pause", "vm1"]).unwrap();
        assert!(matches!(*cli.command, Commands::Pause { name } if name == "vm1"));

        let cli = parse(&["veyron", "unpause", "vm1"]).unwrap();
        assert!(matches!(*cli.command, Commands::Unpause { name } if name == "vm1"));
    }

    #[test]
    fn test_resize_command() {
        let cli = parse(&["veyron", "resize", "vm1", "--cpus", "4", "--memory", "8Gi"]).unwrap();
        match *cli.command {
            Commands::Resize {
                name, cpus, memory, ..
            } => {
                assert_eq!(name, "vm1");
                assert_eq!(cpus, Some(4));
                assert_eq!(memory, Some("8Gi".to_string()));
            }
            _ => panic!("Expected Resize command"),
        }

        // Test with only cpus
        let cli = parse(&["veyron", "resize", "vm1", "--cpus", "2"]).unwrap();
        match *cli.command {
            Commands::Resize {
                name, cpus, memory, ..
            } => {
                assert_eq!(name, "vm1");
                assert_eq!(cpus, Some(2));
                assert!(memory.is_none());
            }
            _ => panic!("Expected Resize command"),
        }
    }

    #[test]
    fn test_namespace_default() {
        let cli = parse(&["veyron", "list"]).unwrap();
        assert_eq!(cli.namespace, "default");
    }

    #[test]
    fn test_namespace_override() {
        let cli = parse(&["veyron", "--namespace", "prod", "list"]).unwrap();
        assert_eq!(cli.namespace, "prod");
    }

    #[test]
    fn test_verbose_flag() {
        let cli = parse(&["veyron", "-v", "list"]).unwrap();
        assert!(cli.verbose);
    }

    #[test]
    fn test_generate_command() {
        let cli = parse(&[
            "veyron",
            "generate",
            "test-vm",
            "--template",
            "ubuntu",
            "--format",
            "json",
        ])
        .unwrap();
        match *cli.command {
            Commands::Generate {
                name,
                template,
                format,
                ..
            } => {
                assert_eq!(name, "test-vm");
                assert_eq!(template, Some("ubuntu".to_string()));
                assert_eq!(format, "json");
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn test_templates_command() {
        let cli = parse(&["veyron", "templates"]).unwrap();
        assert!(matches!(
            *cli.command,
            Commands::Templates {
                by_family: false,
                source: None,
                ..
            }
        ));
    }

    #[test]
    fn test_profile_create_from_file_needs_no_sizing_flags() {
        let cli = parse(&["veyron", "profile-create", "p", "--from-file", "p.yaml"]).unwrap();
        assert!(matches!(
            *cli.command,
            Commands::ProfileCreate {
                cpus: None,
                from_file: Some(_),
                ..
            }
        ));
        // Without a file the sizing flags are still required.
        assert!(parse(&["veyron", "profile-create", "p"]).is_err());
        // A file plus sizing flags is ambiguous.
        assert!(
            parse(&[
                "veyron",
                "profile-create",
                "p",
                "--from-file",
                "f",
                "--cpus",
                "2"
            ])
            .is_err()
        );
        let cli = parse(&[
            "veyron",
            "profile-create",
            "p",
            "--cpus",
            "2",
            "--memory",
            "4Gi",
            "--disk-size",
            "10Gi",
        ])
        .unwrap();
        assert!(matches!(
            *cli.command,
            Commands::ProfileCreate { cpus: Some(2), .. }
        ));
    }

    #[test]
    fn test_validate_command() {
        let cli = parse(&["veyron", "validate", "config.yaml"]).unwrap();
        match *cli.command {
            Commands::Validate { file } => assert_eq!(file, "config.yaml"),
            _ => panic!("Expected Validate command"),
        }
    }

    #[test]
    fn test_profiles_command() {
        let cli = parse(&["veyron", "profiles", "--details"]).unwrap();
        match *cli.command {
            Commands::Profiles { details, .. } => assert!(details),
            _ => panic!("Expected Profiles command"),
        }
    }

    #[test]
    fn test_health_command() {
        let cli = parse(&["veyron", "health", "my-vm", "--detailed"]).unwrap();
        match *cli.command {
            Commands::Health {
                target, detailed, ..
            } => {
                assert_eq!(target, "my-vm");
                assert!(detailed);
            }
            _ => panic!("Expected Health command"),
        }
    }

    #[test]
    fn test_cost_analyze() {
        let cli = parse(&["veyron", "cost-analyze", "db-vm", "--period", "weekly"]).unwrap();
        match *cli.command {
            Commands::CostAnalyze { vm, period, .. } => {
                assert_eq!(vm, Some("db-vm".to_string()));
                assert_eq!(period, "weekly");
            }
            _ => panic!("Expected CostAnalyze command"),
        }
    }

    #[test]
    fn test_security_scan() {
        let cli = parse(&[
            "veyron",
            "security-scan",
            "web-vm",
            "--scan-type",
            "deep",
            "--containers",
        ])
        .unwrap();
        match *cli.command {
            Commands::SecurityScan {
                vm,
                scan_type,
                containers,
                ..
            } => {
                assert_eq!(vm, "web-vm");
                assert_eq!(scan_type, "deep");
                assert!(containers);
            }
            _ => panic!("Expected SecurityScan command"),
        }
    }

    #[test]
    fn test_tui_command() {
        let cli = parse(&["veyron", "tui", "--basic"]).unwrap();
        match *cli.command {
            Commands::Tui { basic, .. } => assert!(basic),
            _ => panic!("Expected Tui command"),
        }
    }

    #[test]
    fn namespace_works_after_the_command_as_well_as_before() {
        let after = Cli::try_parse_from(["veyron", "ls", "--namespace", "dev"]).unwrap();
        let before = Cli::try_parse_from(["veyron", "--namespace", "dev", "ls"]).unwrap();
        assert_eq!(
            (after.namespace.as_str(), before.namespace.as_str()),
            ("dev", "dev")
        );
    }

    #[test]
    fn the_core_lifecycle_commands_show_an_example() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        for name in [
            "create", "list", "get", "delete", "start", "stop", "restart", "resize", "clone",
            "status", "logs", "generate",
        ] {
            let help = cmd
                .find_subcommand(name)
                .unwrap()
                .clone()
                .render_long_help()
                .to_string();
            assert!(help.contains("veyron "), "{name} has no example in --help");
            assert!(help.contains("Example"), "{name} has no Examples section");
        }
    }

    #[test]
    fn generate_help_says_it_prints_a_config_not_a_manifest() {
        use clap::CommandFactory;
        let help = Cli::command()
            .find_subcommand("generate")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(help.contains("VM config"), "{help}");
        assert!(help.contains("--machine"), "{help}");
    }

    #[test]
    fn test_unknown_command_fails() {
        assert!(parse(&["veyron", "nonexistent"]).is_err());
    }

    #[test]
    fn test_missing_required_arg_fails() {
        assert!(parse(&["veyron", "create"]).is_err()); // name is required
    }

    #[test]
    fn test_clone_command() {
        let cli = parse(&["veyron", "clone", "source-vm", "clone-vm"]).unwrap();
        match *cli.command {
            Commands::Clone { source, target, .. } => {
                assert_eq!(source, "source-vm");
                assert_eq!(target, "clone-vm");
            }
            _ => panic!("Expected Clone command"),
        }
    }

    #[test]
    fn test_snapshot_create() {
        let cli = parse(&["veyron", "snapshot-create", "my-vm", "--name", "snap1"]).unwrap();
        match *cli.command {
            Commands::SnapshotCreate { vm, name, .. } => {
                assert_eq!(vm, "my-vm");
                assert_eq!(name, Some("snap1".to_string()));
            }
            _ => panic!("Expected SnapshotCreate command"),
        }
    }

    #[test]
    fn test_backup_create() {
        let cli = parse(&["veyron", "backup-create", "db-vm", "--name", "nightly"]).unwrap();
        match *cli.command {
            Commands::BackupCreate { vm, name } => {
                assert_eq!(vm, "db-vm");
                assert_eq!(name.as_deref(), Some("nightly"));
            }
            _ => panic!("Expected BackupCreate command"),
        }
        // Flags that were only echoed back are gone, so they are errors now.
        for flag in ["--backup-type", "--compression"] {
            assert!(
                parse(&["veyron", "backup-create", "db-vm", flag, "x"]).is_err(),
                "{flag}"
            );
        }
        assert!(parse(&["veyron", "backup-create", "db-vm", "--no-encryption"]).is_err());
        assert!(
            parse(&[
                "veyron",
                "backup-verify",
                "b",
                "--verification-type",
                "full"
            ])
            .is_err()
        );
    }

    #[test]
    fn test_migrate_and_evacuate_take_yes_and_dry_run() {
        let cli = parse(&["veyron", "migrate", "vm1", "--dry-run", "-y"]).unwrap();
        match *cli.command {
            Commands::Migrate { plan, yes, .. } => assert!(plan && yes),
            _ => panic!("Expected Migrate command"),
        }
        let cli = parse(&["veyron", "evacuate-node", "n1", "--dry-run", "--yes"]).unwrap();
        match *cli.command {
            Commands::EvacuateNode { plan, yes, .. } => assert!(plan && yes),
            _ => panic!("Expected EvacuateNode command"),
        }
        let cli = parse(&["veyron", "recovery-execute", "dr", "--yes"]).unwrap();
        match *cli.command {
            Commands::RecoveryExecute { yes, dry_run, .. } => assert!(yes && !dry_run),
            _ => panic!("Expected RecoveryExecute command"),
        }
    }

    #[test]
    fn test_migrate_command() {
        let cli = parse(&[
            "veyron",
            "migrate",
            "vm1",
            "--target-node",
            "node2",
            "--plan",
        ])
        .unwrap();
        match *cli.command {
            Commands::Migrate {
                vm,
                target_node,
                plan,
                ..
            } => {
                assert_eq!(vm, "vm1");
                assert_eq!(target_node, Some("node2".to_string()));
                assert!(plan);
            }
            _ => panic!("Expected Migrate command"),
        }
    }

    #[test]
    fn test_events_command() {
        let cli = parse(&["veyron", "events", "--limit", "25"]).unwrap();
        match *cli.command {
            Commands::EventsList { limit, .. } => assert_eq!(limit, 25),
            _ => panic!("Expected EventsList"),
        }
    }

    #[test]
    fn test_nodes_command() {
        let cli = parse(&["veyron", "nodes"]).unwrap();
        assert!(matches!(*cli.command, Commands::NodesList { .. }));
    }

    #[test]
    fn test_pods_command() {
        let cli = parse(&["veyron", "pods", "--output", "json"]).unwrap();
        match *cli.command {
            Commands::PodsList { output } => assert_eq!(output, "json"),
            _ => panic!("Expected PodsList"),
        }
    }

    #[test]
    fn test_search_command() {
        let cli = parse(&["veyron", "search", "running", "vms", "in", "production"]).unwrap();
        match *cli.command {
            Commands::Search { ref query, .. } => {
                assert_eq!(query, &["running", "vms", "in", "production"]);
            }
            _ => panic!("Expected Search"),
        }
    }

    #[test]
    fn test_troubleshoot_command() {
        let cli = parse(&["veyron", "troubleshoot", "my-vm"]).unwrap();
        match *cli.command {
            Commands::Troubleshoot { ref name } => assert_eq!(name, "my-vm"),
            _ => panic!("Expected Troubleshoot"),
        }
    }

    #[test]
    fn test_capacity_command() {
        let cli = parse(&["veyron", "capacity", "--detailed"]).unwrap();
        match *cli.command {
            Commands::Capacity { detailed, .. } => assert!(detailed),
            _ => panic!("Expected Capacity"),
        }
    }

    #[test]
    fn test_placement_command() {
        let cli = parse(&["veyron", "placement", "my-vm", "--strategy", "binpack"]).unwrap();
        match *cli.command {
            Commands::Placement {
                ref name,
                ref strategy,
            } => {
                assert_eq!(name, "my-vm");
                assert_eq!(strategy, "binpack");
            }
            _ => panic!("Expected Placement"),
        }
    }

    #[test]
    fn test_run_strategy_is_case_insensitive_and_rejects_unknown() {
        let cli = parse(&["veyron", "run-strategy", "vm", "halted"]).unwrap();
        match *cli.command {
            Commands::RunStrategy { strategy, .. } => assert_eq!(strategy, RunStrategyArg::Halted),
            _ => panic!("Expected RunStrategy"),
        }
        assert!(parse(&["veyron", "run-strategy", "vm", "rerunonfailure"]).is_ok());
        assert!(parse(&["veyron", "run-strategy", "vm", "Sometimes"]).is_err());
    }

    #[test]
    fn test_hotplug_cpus_with_sockets_alias() {
        for flag in ["--cpus", "--sockets"] {
            let cli = parse(&["veyron", "hotplug", "vm", flag, "6"]).unwrap();
            match *cli.command {
                Commands::Hotplug { cpus, .. } => assert_eq!(cpus, Some(6)),
                _ => panic!("Expected Hotplug"),
            }
        }
    }

    #[test]
    fn test_enum_like_flags_reject_unknown_values() {
        assert!(parse(&["veyron", "resources", "--sort-by", "mem"]).is_err());
        assert!(parse(&["veyron", "resources", "--sort-by", "memory", "-o", "yaml"]).is_ok());
        assert!(parse(&["veyron", "placement", "vm", "--strategy", "binpak"]).is_err());
        assert!(parse(&["veyron", "capacity", "-o", "xml"]).is_err());
        assert!(parse(&["veyron", "status", "vm", "-o", "json"]).is_ok());
        assert!(parse(&["veyron", "search"]).is_err());
        assert!(parse(&["veyron", "search", "running", "-A", "-o", "json"]).is_ok());
    }

    #[test]
    fn test_clusters_list_command() {
        let cli = parse(&["veyron", "clusters-list"]).unwrap();
        assert!(matches!(*cli.command, Commands::ClustersList { .. }));
    }

    #[test]
    fn test_clusters_discover_command() {
        let cli = parse(&["veyron", "clusters-discover"]).unwrap();
        assert!(matches!(*cli.command, Commands::ClustersDiscover));
    }

    #[test]
    fn test_gitops_diff_command() {
        let cli = parse(&["veyron", "gitops-diff", "--directory", "manifests"]).unwrap();
        match *cli.command {
            Commands::GitopsDiff {
                ref directory,
                exit_code,
            } => {
                assert_eq!(directory, "manifests");
                assert!(!exit_code);
            }
            _ => panic!("Expected GitopsDiff"),
        }
    }

    #[test]
    fn test_gitops_status_command() {
        let cli = parse(&["veyron", "gitops-status"]).unwrap();
        assert!(matches!(*cli.command, Commands::GitopsStatus));
    }

    #[test]
    fn test_list_json_command() {
        let cli = parse(&["veyron", "list-json"]).unwrap();
        assert!(matches!(*cli.command, Commands::ListJson));
    }

    #[test]
    fn the_help_text_describes_what_veyron_manages_and_lists_each_variable_once() {
        use clap::CommandFactory;
        let mut cmd = Cli::command();
        let long = cmd.render_long_help().to_string();
        assert!(
            !long.contains("KubeVirt"),
            "veyron manages Kairon Machines: {long}"
        );
        assert!(!long.contains("legacy alias"), "{long}");
        assert!(!long.contains("virt-launcher"), "{long}");
        // the env block of the long description names each variable on one line
        let env_lines = long
            .lines()
            .filter(|l| l.trim_start().starts_with("VEYRON_NAMESPACE "))
            .count();
        assert_eq!(env_lines, 1, "{long}");
        assert!(long.contains("KAIRON_NODE_CONSOLE_TOKEN"), "{long}");
        let create = cmd
            .find_subcommand_mut("create")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!create.contains("rhel"), "rhel is not a template: {create}");
        assert!(create.contains("veyron templates"), "{create}");
    }

    #[test]
    fn ssh_and_logs_help_are_accurate() {
        use clap::CommandFactory;
        let mut cmd = Cli::command();
        let ssh = cmd
            .find_subcommand_mut("ssh")
            .unwrap()
            .render_long_help()
            .to_string();
        assert_eq!(ssh.matches("default: root").count(), 1, "{ssh}");
        assert!(ssh.contains("--user ubuntu"), "{ssh}");
        let logs = cmd
            .find_subcommand_mut("logs")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!logs.contains("virt-launcher"), "{logs}");
        assert!(logs.contains("FluxVM"), "{logs}");
    }

    #[test]
    fn kubeconfig_and_config_work_after_the_subcommand_too() {
        let cli = parse(&["veyron", "ls", "--kubeconfig", "/x/kc"]).unwrap();
        assert_eq!(cli.kubeconfig.as_deref(), Some("/x/kc"));
        let cli = parse(&["veyron", "--kubeconfig", "/y/kc", "ls"]).unwrap();
        assert_eq!(cli.kubeconfig.as_deref(), Some("/y/kc"));
    }

    #[test]
    fn create_takes_backend_network_netns_and_image_path() {
        let cli = parse(&[
            "veyron",
            "create",
            "fx",
            "-t",
            "ubuntu-24.04",
            "--backend",
            "flux-vm",
            "--network",
            "tap",
            "--netns",
            "--image-path",
            "/var/lib/fluxvm/images/u.raw",
        ])
        .unwrap();
        match *cli.command {
            Commands::Create {
                backend,
                network,
                netns,
                image_path,
                ..
            } => {
                assert_eq!(backend.as_deref(), Some("flux-vm"));
                assert_eq!(network.as_deref(), Some("tap"));
                assert!(netns);
                assert_eq!(image_path.as_deref(), Some("/var/lib/fluxvm/images/u.raw"));
            }
            _ => panic!("Expected Create"),
        }
        assert!(parse(&["veyron", "create", "x", "--backend", "xen"]).is_err());
    }

    #[test]
    fn tenants_create_only_sees_a_namespace_that_was_typed() {
        let namespace = |args: &[&str]| {
            let mut argv = vec![
                "veyron",
                "tenants-create",
                "t",
                "--owner",
                "o",
                "--email",
                "e@x.io",
            ];
            argv.extend(args);
            match *super::parse_args(argv).unwrap().command {
                super::Commands::TenantsCreate { namespace, .. } => namespace,
                _ => unreachable!(),
            }
        };
        assert_eq!(namespace(&[]), None);
        assert_eq!(namespace(&["--namespace", "x"]).as_deref(), Some("x"));
    }
}
