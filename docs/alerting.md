# Alerts and notification channels

Veyron sends the alerts it shows to the places you choose: email (SMTP), Slack, Microsoft Teams, PagerDuty and signed webhooks.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Channel CRUD (API, CLI, console), secrets in a Kubernetes Secret | built | unit tests and a mocked Kubernetes API; not yet on a cluster |
| Delivery to Slack, Teams, PagerDuty, webhook, SMTP | built | unit tests against a local HTTP listener and a local SMTP server; not against the real services |
| SMTP `starttls` and `tls` (implicit) | built | **not tested** against a TLS server; only plain SMTP (lab opt-in) is covered by tests |
| Alert worker (sends `alert.triggered` / `alert.resolved`) | built | unit tests for the state machine and for delivery to a local listener; not run on a cluster |
| Test send (`channel-test`, `alerts-test`, `webhook-test`, `Send test`) | built | same as delivery |
| Alert rules with a metric threshold | **stored only** | nothing evaluates a metric against them; `evaluated` is `false` in the API |

The alerts that fire come from what `GET /alerts` already shows: Kubernetes Warning events about live objects, minus the ones that recovered or were resolved by someone.

One alert is computed by Veyron itself, not read from an event: **`EgressPolicyStale`** (warning, on a Machine). It fires when a VM's network access has been left in Learn mode (`audit`) longer than `VEYRON_EGRESS_LEARN_MAX_DAYS` (default 7) or in Open mode longer than `VEYRON_EGRESS_OPEN_MAX_DAYS` (default 14); `0` turns that check off. Allow-list and loopback policies are never reported, however old. Veyron stamps the annotation `veyron.io/egress-changed-at` whenever it writes a VM's policy; a Machine without it (policy set before this check existed, or written by something else) is dated from its creation time and the message says "at least" N days. The alert's time is when the VM became overdue, so it is announced once, and it resolves when the policy changes or someone resolves it. Tested on fixtures only; not run on a cluster.

## Routing

A channel receives an alert when it is enabled, the alert is at or above the channel's `min_severity` (`info`, `warning`, `critical`) and the channel lists the event (`alert.triggered`, `alert.resolved`, `alert.*` or `*`; default: both). A channel does not replay alerts that fired before it was created. Webhooks made with `webhook-create` that subscribe to `alert.triggered`, `alert.resolved`, `alert.*` or `*` get the same events.

The worker polls every 30 seconds (`VEYRON_ALERT_NOTIFY_INTERVAL_SECS`, `0` turns it off). What it has sent is kept in the ConfigMap `veyron-alert-notify-state`, so a restart does not repeat an alert. An alert is announced as resolved only after it is missing from two polls in a row. Run one veyron-api replica: two replicas would each send. Failed deliveries are retried twice (after 1 s and 4 s); the last result is shown on the channel.

## Channels

Channels live in the namespace veyron-api runs in (`VEYRON_NAMESPACE`). Each is a ConfigMap `notify-channel-<name>` (settings, last delivery result) and, when it has secrets, a Secret `notify-channel-<name>-secret`. The API never returns a secret and error messages have secret values removed.

| Kind | Settings | Secret |
|---|---|---|
| `smtp` | `host`, `port` (587; 465 for `tls`; 25 for `none`), `security` (`starttls` default, `tls`, `none`), `username`, `from`, `to` (list) | `password` |
| `slack` | the incoming-webhook URL | the URL (its path is the credential) |
| `teams` | a Workflows or connector URL (sent as an Adaptive Card) | the URL |
| `pagerduty` | `api_url` (default `https://events.pagerduty.com/v2/enqueue`) | `routing_key`; triggers and resolves use `dedup_key = veyron-<alert id>` |
| `webhook` | `url` | optional `secret`: each request carries `X-Veyron-Signature: sha256=<HMAC-SHA256 of the body>` |

## Safety rules for targets (SSRF guard)

Every outbound connection is resolved first and refused when any address is loopback, private (RFC 1918), link-local (including 169.254.169.254), carrier-grade NAT, multicast, unspecified or unique-local IPv6, or when the name ends in `.local`, `.internal`, `.svc`, `.cluster.local` and similar. The connection goes to the checked address, redirects are not followed, and URLs must be `https://` with no user name or password. A password is not sent over an unencrypted SMTP connection.

**Lab opt-in.** An administrator can set `VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true` on the veyron-api deployment. Private and loopback targets and plain `http://` are then allowed, for every channel and webhook, so delivery can be tested on a lab network. TLS certificates are still verified. Leave it unset in production. The same variable in your shell lets the CLI test commands reach a lab target.

## API

| Route | Role | Notes |
|---|---|---|
| `GET /notification-channels` | Admin | channels without secrets (`secret_configured`, `target`, `last_delivery_*`) |
| `POST /notification-channels` | Admin | body: `name`, `kind`, `min_severity`, `events`, `enabled` and the kind's settings; 400 when the target is refused, 409 when the name exists |
| `PUT /notification-channels/:name` | Admin | `enabled`, `min_severity` |
| `DELETE /notification-channels/:name` | Admin | removes the Secret too; 404 when missing |
| `POST /notification-channels/:name/test` | Admin | sends from the server; returns `success`, `detail`, `latency_ms` |
| `POST /webhooks/:id/test` | Write | the same for a registered webhook; 404 when missing |
| `GET /alert-rules`, `DELETE /alert-rules/:name` | ReadOnly, Write | stored rules (`POST /alerts` creates them) |

## CLI

```
veyron --namespace veyron-system channel-create ops-chat --kind slack --url https://hooks.slack.com/services/...
veyron --namespace veyron-system channel-create ops-mail --kind smtp --host smtp.example.com --from veyron@example.com --to oncall@example.com
veyron --namespace veyron-system channel-list
veyron --namespace veyron-system channel-test ops-chat
veyron --namespace veyron-system alerts-test          # every enabled channel
veyron --namespace veyron-system webhook-test ci-notify
veyron --namespace veyron-system channel-update ops-chat --min-severity critical
veyron --namespace veyron-system channel-delete ops-chat
veyron alerts-create / alerts-list / alerts-active / alerts-resolve
```

Secrets are read from `VEYRON_CHANNEL_URL`, `VEYRON_CHANNEL_SECRET`, `VEYRON_CHANNEL_ROUTING_KEY` and `VEYRON_CHANNEL_PASSWORD` (or the matching flags) and never printed. The CLI talks to the cluster directly, as `webhook-create` does, so `channel-test`, `alerts-test` and `webhook-test` send from the machine you run them on; the console's Send test sends from veyron-api. `alerts-create`, `alerts-list` and `alerts-active` now use the cluster, not a file in `~/.local/share/veyron`; rules saved in the old file are not migrated.

## Console

Security > Notification channels (admin only): add, test, enable or disable, and delete channels; the last delivery result and error are shown.

## Daily digest

One short message a day to the notification channels, so a quiet day is visible and not only a bad one: alerts firing, nodes ready, machines running, pods failing, pending or crash-looping. Anything Veyron could not read is named as unread, never reported as healthy.

- Off unless `VEYRON_DIGEST_ENABLED=1`. Sent once a day after `VEYRON_DIGEST_HOUR_UTC` (default 6). The day it was last sent is kept in the ConfigMap `veyron-digest-state`, so a restart does not send it twice. Run one `veyron-api` replica.
- It goes out as an `info` event (`warning` when something needs a look), so a channel that accepts only warning and above will skip a quiet day's digest.
- `GET /api/v1/notification-channels/digest` previews it and `POST /api/v1/notification-channels/digest/send` sends it now. Both are Admin only. The Notification channels page has Preview daily digest and Send digest now.
- It is a snapshot of now, not a 24-hour history: Veyron does not keep one to summarise.
