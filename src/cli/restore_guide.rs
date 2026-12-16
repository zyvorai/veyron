// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron restore-preview|restore-start|restore-status|restore-abort`: guided restore with a
//! server-side re-preview. A restore always creates a new Machine; it never overwrites one.

use clap::{Args, Subcommand};

const RESTORE_HELP: &str = "\
Guided restore always creates a NEW Machine from a completed backup or a disk snapshot; it never
restores over an existing Machine, and there is no unattended mode. Not verified on hardware: tested
against a fake cluster only.

Flow: restore-preview (read-only; prints what will be created, what exists, blockers, warnings and a
preview hash) -> review -> restore-start --preview-hash <hash>. The start re-runs the preview; if
there is any blocker or the preview changed, nothing is created and the fresh preview is printed
(exit status is non-zero). If the target name is taken, choose another --target.

The run is stored in the cluster (a ConfigMap in --namespace, which must be the namespace veyron-api
runs in, usually veyron-system) and followed by veyron-api, which also sends a notification to your
channels when it ends. restore-abort is best effort: Kairon cannot interrupt a disk copy that is
already running on a node.

EXAMPLES:
  veyron --namespace veyron-system restore-preview --backup b1 --target web-copy
  veyron --namespace veyron-system restore-start --backup b1 --target web-copy --preview-hash <hash>
  veyron --namespace veyron-system restore-status rr-20260101120000-ab12cd";

#[derive(Args, Debug, Clone)]
#[command(group(clap::ArgGroup::new("source").required(true).args(["backup", "snapshot"])))]
pub struct RestoreSelect {
    /// Restore this backup (must be Complete)
    #[arg(long)]
    pub backup: Option<String>,
    /// Restore this disk snapshot (must be ready; VM-state checkpoints are refused)
    #[arg(long)]
    pub snapshot: Option<String>,
    /// Namespace of the backup or snapshot
    #[arg(long, default_value = "default")]
    pub source_namespace: String,
    /// Name of the NEW Machine
    #[arg(long)]
    pub target: String,
    /// Namespace of the new Machine (must be the source namespace)
    #[arg(long)]
    pub target_namespace: Option<String>,
    /// Power the new Machine on when the restore finishes (default: leave it off)
    #[arg(long)]
    pub start: bool,
    /// Warn when the source is older than this many days
    #[arg(long)]
    pub warn_age_days: Option<i64>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum RestoreGuideCommands {
    /// Preview a guided restore: what is created, what exists, blockers, warnings, and the preview hash (changes nothing)
    #[command(after_help = RESTORE_HELP)]
    RestorePreview {
        #[command(flatten)]
        select: RestoreSelect,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Start a guided restore into a new Machine (needs the preview hash; re-checked on the server)
    #[command(after_help = RESTORE_HELP)]
    RestoreStart {
        #[command(flatten)]
        select: RestoreSelect,
        /// The preview_hash restore-preview printed
        #[arg(long)]
        preview_hash: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// List guided restores, or show one with its phases and timestamps
    #[command(after_help = RESTORE_HELP)]
    RestoreStatus {
        /// Restore id (omit to list)
        id: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Abort a running guided restore (best effort; the new Machine is left in place)
    #[command(after_help = RESTORE_HELP)]
    RestoreAbort {
        /// Restore id
        id: String,
    },
}
