// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron sla-*` and `veyron status-page-*`: SLA figures from the Time Machine recording and the
//! public status page builder.

use clap::Subcommand;

const SLA_HELP: &str = "\
Availability comes only from the Time Machine recording. A stretch with no recorded frame is
'no data', never up or down, and every figure is shown with its coverage. A window longer than the
recording says so. Targets are stored in the cluster (ConfigMap veyron-sla-targets) in --namespace,
which must be the namespace veyron-api runs in (usually veyron-system).

EXAMPLES:
  veyron --namespace veyron-system sla-report
  veyron --namespace veyron-system sla-target-set --default 99.9 --group web=99.95 --tenant acme=99.5
  veyron --namespace veyron-system sla-report -o json";

const STATUS_HELP: &str = "\
The page is stored in the cluster (ConfigMap veyron-status-page) and is OFF until published.
When published it is served without a key at /api/v1/public/status.json and /api/v1/public/status.html
and shows only: the title and description, each component's name, status and last update, and each
incident's title, text, status and last update. Machine names, namespaces and addresses are not
shown unless a component sets exposeSource (its kind and name, never its namespace).

status-page-apply reads the page from a JSON or YAML file:
  title: Acme status
  description: Live status of Acme services
  components:
    - name: Website
      source: {kind: group, name: web}
    - name: Database
      source: {kind: machine, namespace: prod, name: db-1}
  incidents:
    - title: Slow site
      body: We are looking into it.
      status: investigating
      componentIds: [website]

EXAMPLES:
  veyron --namespace veyron-system status-page-apply page.yaml
  veyron --namespace veyron-system status-page-preview
  veyron --namespace veyron-system status-page-publish --plan-hash <hash> --confirm 'Acme status'
  veyron --namespace veyron-system status-page-override database --status maintenance --reason 'Planned upgrade' --expires-minutes 60";

#[derive(Subcommand, Debug, Clone)]
pub enum SlaCommands {
    /// Availability per tenant, group and machine over 24h, 7d and 30d, with coverage, breaches and error-budget burn
    #[command(after_help = SLA_HELP)]
    SlaReport {
        /// How many machines to list (worst first, 1 to 300)
        #[arg(long, default_value_t = 50)]
        machines: usize,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Show the SLA targets
    SlaTargets {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Set SLA targets (percent, above 50 and below 100); unchanged targets are kept
    #[command(after_help = SLA_HELP)]
    SlaTargetSet {
        /// Default target for everything without its own
        #[arg(long)]
        default: Option<f64>,
        /// A machine group's target, NAME=PERCENT (repeat)
        #[arg(long = "group")]
        groups: Vec<String>,
        /// A tenant's target, ID=PERCENT (repeat)
        #[arg(long = "tenant")]
        tenants: Vec<String>,
        /// Remove a group's own target (repeat)
        #[arg(long = "clear-group")]
        clear_groups: Vec<String>,
        /// Remove a tenant's own target (repeat)
        #[arg(long = "clear-tenant")]
        clear_tenants: Vec<String>,
    },

    /// Show the status page definition (the stored page, not what the public sees)
    #[command(after_help = STATUS_HELP)]
    StatusPageShow {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Save the status page from a JSON or YAML file (never publishes it; overrides are kept)
    #[command(after_help = STATUS_HELP)]
    StatusPageApply {
        /// File with the page definition
        file: String,
    },

    /// What the public would see, the plan hash to publish with and warnings about leaked names
    #[command(after_help = STATUS_HELP)]
    StatusPagePreview {
        /// Preview this file as a draft without saving it
        #[arg(long)]
        file: Option<String>,
        /// Print the HTML page instead of the summary
        #[arg(long)]
        html: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Publish the page to the world: needs the plan hash from the preview and the page title typed in full
    #[command(after_help = STATUS_HELP)]
    StatusPagePublish {
        /// planHash from status-page-preview
        #[arg(long)]
        plan_hash: String,
        /// The page title, exactly
        #[arg(long)]
        confirm: String,
    },

    /// Take the page off the public endpoints
    StatusPageUnpublish,

    /// Set a component's status by hand (your name and the time are recorded; the reason stays private)
    #[command(after_help = STATUS_HELP)]
    StatusPageOverride {
        /// Component id
        component: String,
        /// operational, degraded, partial_outage, major_outage or maintenance
        #[arg(long)]
        status: String,
        /// Why (kept with your name; never shown publicly)
        #[arg(long)]
        reason: String,
        /// End the override after this many minutes (default: until cleared)
        #[arg(long)]
        expires_minutes: Option<i64>,
    },

    /// Remove a component's manual status
    StatusPageOverrideClear {
        /// Component id
        component: String,
    },
}
