// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron channel-*`, `alerts-test` and `webhook-test`: notification channels in the cluster.

use clap::Subcommand;

const CHANNEL_HELP: &str = "\
Channels are stored in the cluster (a ConfigMap plus a Secret) in --namespace, which must be the
namespace veyron-api runs in (VEYRON_NAMESPACE, usually veyron-system). The alert worker in
veyron-api sends alert.triggered and alert.resolved to every enabled channel.

KINDS and their settings:
  smtp       --host --from --to a@x,b@y [--port --security starttls|tls|none --username; password in $VEYRON_CHANNEL_PASSWORD]
  slack      --url <incoming webhook URL>     (or $VEYRON_CHANNEL_URL)
  teams      --url <Workflows/connector URL>  (or $VEYRON_CHANNEL_URL)
  pagerduty  routing key in $VEYRON_CHANNEL_ROUTING_KEY (Events API v2) [--api-url]
  webhook    --url https://... [signing key in $VEYRON_CHANNEL_SECRET -> X-Veyron-Signature: sha256=HMAC]

TARGETS must be https and public. A lab network can be allowed by an administrator setting
VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true on the veyron-api deployment (and on this shell for tests).
Secrets are read from the environment so they stay out of shell history and `ps`; they are never printed.

EXAMPLES:
  veyron --namespace veyron-system channel-create ops-chat --kind slack --url https://hooks.slack.com/services/...
  veyron --namespace veyron-system channel-create ops-mail --kind smtp --host smtp.example.com --from veyron@example.com --to oncall@example.com
  veyron --namespace veyron-system channel-test ops-chat";

#[derive(Subcommand, Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum NotifyCommands {
    /// List notification channels (SMTP, Slack, Teams, PagerDuty, webhook)
    ChannelList {
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Create a notification channel (secrets come from the environment, see below)
    #[command(after_help = CHANNEL_HELP)]
    ChannelCreate {
        /// Channel name (lowercase letters, digits, '-')
        name: String,
        /// smtp, slack, teams, pagerduty or webhook
        #[arg(long)]
        kind: String,
        /// Lowest severity to send: info, warning or critical
        #[arg(long, default_value = "info")]
        min_severity: String,
        /// Events to send, comma-separated (alert.triggered, alert.resolved, alert.*, *)
        #[arg(long, value_delimiter = ',')]
        events: Vec<String>,
        /// Create it disabled
        #[arg(long)]
        disabled: bool,
        /// webhook/slack/teams target URL
        #[arg(long, env = "VEYRON_CHANNEL_URL", hide_env_values = true)]
        url: Option<String>,
        /// webhook HMAC signing key
        #[arg(long, env = "VEYRON_CHANNEL_SECRET", hide_env_values = true)]
        secret: Option<String>,
        /// pagerduty routing key
        #[arg(long, env = "VEYRON_CHANNEL_ROUTING_KEY", hide_env_values = true)]
        routing_key: Option<String>,
        /// pagerduty Events API URL (default: the public PagerDuty endpoint)
        #[arg(long)]
        api_url: Option<String>,
        /// smtp server host
        #[arg(long)]
        host: Option<String>,
        /// smtp port (default 587, 465 for tls, 25 for none)
        #[arg(long)]
        port: Option<u16>,
        /// smtp: starttls (default), tls or none
        #[arg(long)]
        security: Option<String>,
        /// smtp user name
        #[arg(long)]
        username: Option<String>,
        /// smtp password
        #[arg(long, env = "VEYRON_CHANNEL_PASSWORD", hide_env_values = true)]
        password: Option<String>,
        /// smtp sender address
        #[arg(long)]
        from: Option<String>,
        /// smtp recipients, comma-separated
        #[arg(long, value_delimiter = ',')]
        to: Vec<String>,
    },

    /// Delete a notification channel and its secret
    ChannelDelete {
        /// Channel name
        name: String,
        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Enable or disable a channel, or change its minimum severity
    ChannelUpdate {
        /// Channel name
        name: String,
        /// enable the channel
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// disable the channel
        #[arg(long)]
        disable: bool,
        /// info, warning or critical
        #[arg(long)]
        min_severity: Option<String>,
    },

    /// Send a test notification through one channel
    ChannelTest {
        /// Channel name
        name: String,
    },

    /// Send a test notification through every enabled channel
    #[command(
        after_help = "Sent from this host, so the target must be reachable from here; veyron-api may have a different network path (use the console's Test button to test from the server)."
    )]
    AlertsTest,

    /// Send a test event to a registered webhook (webhook-create)
    #[command(
        after_help = "Sent from this host, signed like a real delivery. https and public targets only unless VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true is set."
    )]
    WebhookTest {
        /// Webhook ID or name
        webhook: String,
    },
}
