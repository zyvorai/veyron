# Closed-loop remediation

**Mock-only. Not verified on hardware.** The engine is unit-tested against a fake cluster and a fake clock. It has not been run against a real cluster, and its Kubernetes reads, ConfigMap writes and power operations have not been exercised on one.

## What it does

Rules turn a signal that has been true for N minutes into one action from a short allow-list:

| Action | What runs | Existing piece it reuses |
|---|---|---|
| `restart` | power-cycle a machine that should be running | `api::power` restart |
| `start` | start a machine that should be running but is stopped | `api::power` start |
| `repair` | the first runnable step of the guided repair (start or restart) | `machine_health::repairs_for` |
| `scale` | evaluate and apply one existing autoscaler policy now (it keeps its own min, max and cooldown) | `autoscaler::worker::run_policy` |
| `notify` | send a message to the notification channels | `notifications::worker::dispatch` |

There is no delete, fence or migrate action; a rule that names one does not parse. Triggers: `health_below` (the machine health score), `phase_is`, `alert` (a firing alert reason on the machine), each with `for_minutes`.

## Safety, in order of what you meet first

1. **Kill switch, default OFF.** Until an Admin enables the engine it reads nothing, writes nothing and records nothing. `POST /remediation/kill` (or `veyron remediation-kill`, or the big button) switches it off at once; the pass in progress re-reads the switch before every action.
2. **Dry run first.** Enabling gives `dry-run`: matching rules only record "would do" (once per episode). `live` needs a second step with the typed confirmation `ENABLE REMEDIATION`.
3. **Per-rule enable.** A new rule is off.
4. **Protected machines and namespaces are never touched:** label `veyron.io/protected=true` (the label node fencing uses) or `veyron.io/remediation=off`, machines being deleted, and the namespaces in `protected_namespaces` (default `kube-system`, `kube-public`, `veyron-system`, `kairon-system`). The skip is recorded.
5. **Limits** (change with `PUT /remediation/config`): 10 actions per hour in total, 2 per machine per hour, 2 at once (an action counts as in flight for 5 minutes), 900 s cooldown per machine (a rule may set its own), all validated.
6. **Circuit breaker.** After `breaker_failures` (default 3) failures in a row the engine switches itself off and records why. A failure is an action that could not be started, or an action after which the signal was still there `verify_after_secs` (default 600) later. An action that helped resets the count. Enabling again clears the breaker.
7. **Approval mode.** A rule with `approval_required: true` (restart, start, repair) creates an AI proposal (`Proposal`, source `policy`) instead of acting; a person approves it in the existing proposals flow. One proposal per episode.
8. **Idempotency.** Each action has a key `rule|namespace/machine|episode start|attempt`. The key is written to the state ConfigMap before the action runs, so a restarted veyron-api (or a new leader) never repeats it. The price is at-most-once: if the process dies in that window the action is not retried for that episode.
9. **Leader only.** The engine runs inside the snapshot-scheduler Lease loop (every 60 s), so one replica acts.

Every decision is a SOC audit event (`remediation-taken`, `-skipped`, `-would-do`, `-proposed`, `-failed`, `-verified`, `-engine`) and a line in the history ConfigMap `veyron-remediation-history` (newest first, at most 200). Changes by a person (kill, enable, limits, rule saved or deleted) are SOC audit events too.

**Maintenance windows:** there is no maintenance-window API in this version, so rules do not look at one. Switch the engine off or protect machines during planned work. This is stated in the API response.

## Rules

One ConfigMap per rule (`veyron-remediation-rule-<name>`, label `veyron.io/type=remediation-rule`):

```yaml
name: restart-sick
description: Restart a machine that has been unhealthy for 10 minutes
enabled: false          # a new rule is off
trigger: {kind: health_below, score: 40, for_minutes: 10}
action: {kind: restart}
approval_required: false
namespaces: [dev]       # empty = every namespace that is not protected
cooldown_secs: 1800     # optional
```

`trigger.kind`: `health_below {score, for_minutes}`, `phase_is {phases, for_minutes}`, `alert {reason, for_minutes}`. `action.kind`: `restart`, `start`, `repair`, `scale {policy}`, `notify {message?}`. Unknown fields are rejected. `restart` only applies to a machine that should be running and is not stopped; `start` only to one that should be running and is stopped; otherwise the decision is `skipped: not_applicable`.

## State

| ConfigMap | Holds |
|---|---|
| `veyron-remediation-config` | kill switch, mode, limits, breaker |
| `veyron-remediation-rule-<name>` | one rule |
| `veyron-remediation-state` | when each condition started, idempotency keys, recent actions, actions awaiting their check |
| `veyron-remediation-history` | the last 200 decisions |

No new Kubernetes permissions: ConfigMaps in the veyron-api namespace, machines, leases and the power operations are already allowed.

## API

| Route | Role |
|---|---|
| `GET /remediation/status` (engine, limits, rules, last decisions) | ReadOnly |
| `GET /remediation/decisions`, `GET /remediation/rules`, `GET /remediation/rules/:name` | ReadOnly |
| `POST /remediation/dryrun` (what would it do now; changes nothing, whatever the engine state) | Write |
| `POST /remediation/kill`, `POST /remediation/enable {mode, confirm}`, `PUT /remediation/config`, `PUT` and `DELETE /remediation/rules/:name` | Admin |

Responses carry `mock_only: true` and the label.

## CLI

`veyron remediation-status`, `remediation-rules [NAME] [--apply FILE | --enable NAME | --disable NAME | --delete NAME]`, `remediation-dryrun`, `remediation-enable --mode dry-run|live [--confirm 'ENABLE REMEDIATION']`, `remediation-kill [--reason ...]`. Pass `--namespace` (the namespace veyron-api runs in). The CLI runs the same code against the same ConfigMaps, so a change here is what the API's engine does on its next pass.

## Console

Operations > Remediation: engine state, a large kill switch, enable (dry run, live with the typed confirmation), a "what would it do now" preview, the rules with enable/disable/delete, and the decision log.

## Not built

- Maintenance-window awareness (no such API on main).
- Rate limits and breaker are global to the engine, not per rule.
- `scale` only runs an existing autoscaler policy; the engine does not judge whether scaling helped.
- Nothing here can delete, fence or migrate, by design.
