// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron change-*` and `window-*`: change approvals and maintenance windows.

use clap::Subcommand;

const CHANGE_HELP: &str = "\
Not verified on hardware: tested against a fake cluster only.

A disruptive request (stop, delete or migrate one machine) is filed with change-request. A DIFFERENT
person approves it (change-approve) or rejects it (change-reject); the person who filed it cannot.
change-execute re-checks that the machine is unchanged (preview hash), that the request has not
expired, the planned window and, if the window policy is `enforce`, the maintenance windows. It is a
dry run unless you pass --run and type the confirmation it prints.

State is in ConfigMaps in --namespace (the namespace veyron-api runs in). From the CLI you are
recorded as cli:<your OS user>; who you are is only as strong as your access to the cluster. The API
and console use the authenticated caller instead.

EXAMPLES:
  veyron --namespace veyron-system change-request vm.stop --machine prod/db1 --reason 'kernel update OPS-12'
  veyron --namespace veyron-system change-list --status pending
  veyron --namespace veyron-system change-approve cr-1a2b3c4d --comment 'ok for Saturday'
  veyron --namespace veyron-system change-execute cr-1a2b3c4d
  veyron --namespace veyron-system change-execute cr-1a2b3c4d --run --confirm 'EXECUTE cr-1a2b3c4d'";

const WINDOW_HELP: &str = "\
Not verified on hardware: tested against a fake cluster only.

A maintenance window says when disruptive changes (stop, delete, migrate, restore, fence) are meant
to happen. A change is allowed when no enabled window covers it, or a covering window is open now.
The policy is `advisory` by default (nothing is ever refused, only warned); `window-policy enforce`
makes the API answer 409 outside a window.

EXAMPLES:
  veyron --namespace veyron-system window-create sat-night --recurring --days sat --start 22:00 --duration 180 --timezone Asia/Kolkata
  veyron --namespace veyron-system window-create freeze --oneoff --starts 2026-02-01T22:00 --ends 2026-02-02T02:00 --timezone Europe/Berlin --namespace-scope prod
  veyron --namespace veyron-system window-list
  veyron --namespace veyron-system window-check --target-namespace prod
  veyron --namespace veyron-system window-policy enforce";

#[derive(Subcommand, Debug, Clone)]
pub enum ChangeCommands {
    /// File a change request: vm.stop, vm.delete or vm.migrate (others are not implemented)
    #[command(after_help = CHANGE_HELP)]
    ChangeRequest {
        /// vm.stop | vm.delete | vm.migrate
        action: String,
        /// The machine, as NAMESPACE/NAME
        #[arg(long)]
        machine: String,
        /// Why (shown to the approver)
        #[arg(long)]
        reason: String,
        /// vm.migrate: the node to move to
        #[arg(long)]
        target_node: Option<String>,
        /// vm.migrate: auto, live or cold
        #[arg(long)]
        strategy: Option<String>,
        /// Planned window start, RFC 3339 (give both --planned-start and --planned-end)
        #[arg(long)]
        planned_start: Option<String>,
        #[arg(long)]
        planned_end: Option<String>,
        /// Hours until the request expires, decided or not (default 72, at most 720)
        #[arg(long)]
        expiry_hours: Option<u32>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// List change requests, or show one with its history
    #[command(after_help = CHANGE_HELP)]
    ChangeList {
        /// Show this request in full
        id: Option<String>,
        /// pending, approved, rejected, cancelled, expired, executing, executed or failed
        #[arg(long)]
        status: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Approve a request (you must not be the one who filed it)
    #[command(after_help = CHANGE_HELP)]
    ChangeApprove {
        id: String,
        #[arg(long, default_value = "")]
        comment: String,
    },

    /// Reject a request (a comment is required)
    #[command(after_help = CHANGE_HELP)]
    ChangeReject {
        id: String,
        #[arg(long)]
        comment: String,
    },

    /// Cancel a request you filed
    #[command(after_help = CHANGE_HELP)]
    ChangeCancel { id: String },

    /// Run an approved request: a dry run of the re-checks unless --run and --confirm are given
    #[command(after_help = CHANGE_HELP)]
    ChangeExecute {
        id: String,
        /// Really run it (otherwise only the re-checks are shown)
        #[arg(long)]
        run: bool,
        /// Type the confirmation exactly: EXECUTE <id>
        #[arg(long, default_value = "")]
        confirm: String,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// List maintenance windows with the policy and when each opens next
    #[command(after_help = WINDOW_HELP)]
    WindowList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create a maintenance window (recurring or one-off)
    #[command(after_help = WINDOW_HELP)]
    WindowCreate {
        name: String,
        /// A weekly window (default when neither --recurring nor --oneoff is given)
        #[arg(long, conflicts_with = "oneoff")]
        recurring: bool,
        /// A single window between --starts and --ends
        #[arg(long)]
        oneoff: bool,
        /// Recurring: weekdays, comma separated (mon,tue,...); default every day
        #[arg(long, value_delimiter = ',')]
        days: Vec<String>,
        /// Recurring: start time HH:MM in --timezone
        #[arg(long)]
        start: Option<String>,
        /// Recurring: minutes it stays open
        #[arg(long)]
        duration: Option<u32>,
        /// One-off: start, YYYY-MM-DDTHH:MM in --timezone or RFC 3339
        #[arg(long)]
        starts: Option<String>,
        #[arg(long)]
        ends: Option<String>,
        /// IANA time zone, such as Asia/Kolkata (default UTC)
        #[arg(long, default_value = "UTC")]
        timezone: String,
        /// Limit the window to these machine namespaces (comma separated)
        #[arg(long, value_delimiter = ',')]
        namespace_scope: Vec<String>,
        /// Limit it to machines with these labels, key=value (repeatable)
        #[arg(long = "label")]
        labels: Vec<String>,
        /// Limit it to these nodes (comma separated)
        #[arg(long, value_delimiter = ',')]
        node: Vec<String>,
        #[arg(long, default_value = "")]
        description: String,
        /// Create it switched off
        #[arg(long)]
        disabled: bool,
    },

    /// Delete a maintenance window
    #[command(after_help = WINDOW_HELP)]
    WindowDelete { name: String },

    /// Is a change allowed now? Shows the open windows and the next one
    #[command(after_help = WINDOW_HELP)]
    WindowCheck {
        #[arg(long)]
        target_namespace: Option<String>,
        #[arg(long)]
        target_node: Option<String>,
        /// Machine label, key=value (repeatable)
        #[arg(long = "target-label")]
        target_labels: Vec<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Show the window policy, or set it: advisory (default, never refuses) or enforce (409 outside a window)
    #[command(after_help = WINDOW_HELP)]
    WindowPolicy {
        #[arg(value_parser = ["advisory", "enforce"])]
        mode: Option<String>,
    },
}
