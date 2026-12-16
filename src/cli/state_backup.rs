// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron state-backup` and `veyron state-restore`: export and restore Veyron's own configuration.

use clap::Subcommand;

#[derive(Subcommand, Debug, Clone)]
pub enum StateBackupCommands {
    /// Export Veyron's configuration (ConfigMaps, optionally Secrets) to one JSON file
    #[command(after_help = "\
Writes the allow-listed ConfigMaps in the Veyron namespace (alert rules and channels, budgets,
tenants, groups, automation, autoscaler and balancer settings, machine groups, schedules, ...).
Secrets (channel secrets, API key records, user accounts) are included only with --include-secrets,
and then the file is encrypted (AES-256-GCM, Argon2id) with a passphrase read from the environment
variable named by --passphrase-env, or from a prompt. A passphrase is never taken from an argument.
Without --include-secrets the file is plain JSON unless --passphrase-env is given. VM data is not
part of it. Needs a kubeconfig that can read ConfigMaps (and Secrets) in the Veyron namespace.

EXAMPLES:
  veyron state-backup -o veyron-state.json
  VEYRON_BACKUP_PASS=... veyron state-backup --include-secrets --passphrase-env VEYRON_BACKUP_PASS -o state.json")]
    StateBackup {
        /// File to write (mode 0600)
        #[arg(short, long, value_name = "FILE")]
        output: String,
        /// Include Secrets; the file is then encrypted and a passphrase is required
        #[arg(long)]
        include_secrets: bool,
        /// Name of the environment variable that holds the passphrase (prompts if unset)
        #[arg(long, value_name = "VAR")]
        passphrase_env: Option<String>,
        /// Replace the file if it exists
        #[arg(long)]
        force: bool,
    },

    /// Preview or restore a state backup (create or update only; nothing is deleted)
    #[command(after_help = "\
--preview shows what a restore would create, change or skip, and a preview hash. To restore, pass
that hash with --confirm. Objects changed in the cluster after the bundle was taken are skipped
unless --overwrite. An API key that already exists keeps its hash. The restore is refused if the
cluster changed since the preview. An encrypted bundle needs its passphrase (--passphrase-env VAR,
or a prompt).

EXAMPLES:
  veyron state-restore --preview state.json
  veyron state-restore state.json --preview-hash 3f2a... --confirm")]
    StateRestore {
        /// The bundle file
        file: String,
        /// Only show what would change
        #[arg(long, conflicts_with_all = ["confirm", "preview_hash"])]
        preview: bool,
        /// The hash a preview printed
        #[arg(long, value_name = "HASH")]
        preview_hash: Option<String>,
        /// Really restore
        #[arg(long)]
        confirm: bool,
        /// Replace objects changed after the bundle was taken
        #[arg(long)]
        overwrite: bool,
        /// Name of the environment variable that holds the passphrase (prompts if unset)
        #[arg(long, value_name = "VAR")]
        passphrase_env: Option<String>,
        /// Output format
        #[arg(short = 'f', long, default_value = "table", value_parser = ["table", "json"])]
        format: String,
    },
}
