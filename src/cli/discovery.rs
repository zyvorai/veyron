// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron discovery-*`: register hypervisor sources, scan them, plan and migrate.

use clap::Subcommand;

const SOURCE_HELP: &str = "\
Sources are stored in the cluster (a ConfigMap plus a Secret) in --namespace, which must be the
namespace veyron-api runs in. Credentials are read from the environment so they stay out of shell
history and `ps`, and are never printed:
  vcenter / hyperv   --username, password in $VEYRON_SOURCE_PASSWORD
  proxmox            --token-id user@realm!name, secret in $VEYRON_SOURCE_TOKEN_SECRET

Endpoints must be https. Private, loopback and link-local addresses are refused unless --allow-private.
TLS is verified; use --ca-file for a private CA. --insecure-skip-tls-verify turns verification OFF and is audited.
Hyper-V is read over WinRM on HTTPS (port 5986) with Basic authentication (enable AllowBasic on the host; NTLM and
Kerberos are not supported), running a fixed read-only Get-VM script.
Discovery is tested with fakes only, not against a real vCenter, Proxmox or Hyper-V.

EXAMPLE:
  veyron --namespace veyron-system discovery-source-add dc1 --kind vcenter --url https://vc.example.com --username svc@vsphere.local";

#[derive(Subcommand, Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum DiscoveryCommands {
    /// List registered hypervisor sources (vCenter, Proxmox, Hyper-V)
    DiscoverySourceList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Register a hypervisor source (credentials come from the environment)
    #[command(after_help = SOURCE_HELP)]
    DiscoverySourceAdd {
        /// Source name (lowercase letters, digits, dash)
        name: String,
        /// vcenter, proxmox or hyperv
        #[arg(long)]
        kind: String,
        /// https URL of the endpoint
        #[arg(long)]
        url: String,
        #[arg(long)]
        username: Option<String>,
        #[arg(long, env = "VEYRON_SOURCE_PASSWORD", hide_env_values = true)]
        password: Option<String>,
        /// Proxmox API token id, user@realm!name
        #[arg(long)]
        token_id: Option<String>,
        #[arg(long, env = "VEYRON_SOURCE_TOKEN_SECRET", hide_env_values = true)]
        token_secret: Option<String>,
        /// PEM file with the CA bundle that signs the endpoint
        #[arg(long)]
        ca_file: Option<String>,
        /// Turn TLS verification OFF (insecure; audited)
        #[arg(long)]
        insecure_skip_tls_verify: bool,
        /// Allow a private, loopback or link-local address
        #[arg(long)]
        allow_private: bool,
    },

    /// Remove a source and its stored credentials
    DiscoverySourceDelete {
        name: String,
        /// Skip the confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Test the connection and credentials of a source
    DiscoverySourceTest { name: String },

    /// Read-only inventory of a source
    DiscoveryScan {
        source: String,
        #[arg(short, long, default_value = "json", value_parser = ["yaml", "json"])]
        output: String,
    },

    /// Per-VM mapping, compatibility warnings and a plan_hash (creates nothing)
    DiscoveryPlan {
        source: String,
        /// Namespace for the new Machines
        #[arg(long, default_value = "default")]
        target_namespace: String,
        /// Prepended to every machine name
        #[arg(long, default_value = "")]
        name_prefix: String,
        /// VM names to include, comma-separated (default: every non-template VM)
        #[arg(long, value_delimiter = ',')]
        select: Vec<String>,
        /// Import mapping profile for networks and datastores
        #[arg(long)]
        mapping: Option<String>,
        /// Machines created at once (1 to 16)
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        /// Import only the first disk of multi-disk VMs
        #[arg(long)]
        allow_boot_disk_only: bool,
        #[arg(short, long, default_value = "json", value_parser = ["yaml", "json"])]
        output: String,
    },

    /// Dry run (default) or real import of the planned VMs through the h2kvm import path.
    /// A real run is a tracked job that this command runs in the foreground; Ctrl-C marks it
    /// interrupted (resume it with discovery-migrate-resume).
    DiscoveryMigrate {
        source: String,
        #[arg(long, default_value = "default")]
        target_namespace: String,
        #[arg(long, default_value = "")]
        name_prefix: String,
        #[arg(long, value_delimiter = ',')]
        select: Vec<String>,
        #[arg(long)]
        mapping: Option<String>,
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        #[arg(long)]
        allow_boot_disk_only: bool,
        /// JSON file mapping each VM name to its already-exported disk (image_url, sha256, optional format)
        #[arg(long)]
        exports_file: Option<String>,
        /// plan_hash of the plan you reviewed (required with --run)
        #[arg(long)]
        plan_hash: Option<String>,
        /// Create the Machines for real (default is a dry run)
        #[arg(long)]
        run: bool,
        /// Typed phrase, "migrate N vms from SOURCE" (required with --run)
        #[arg(long)]
        confirm: Option<String>,
    },

    /// Status of one migrate job, or the list of recent jobs when no id is given
    DiscoveryMigrateStatus {
        /// Job id (mig-...)
        id: Option<String>,
        #[arg(short, long, default_value = "json", value_parser = ["yaml", "json"])]
        output: String,
    },

    /// Stop a running migrate job before its next VM. Machines already created are kept.
    DiscoveryMigrateAbort { id: String },

    /// Continue an interrupted or aborted migrate job from where it stopped (runs in the foreground)
    DiscoveryMigrateResume { id: String },
}
