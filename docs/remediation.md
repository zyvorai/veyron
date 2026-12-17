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
5. **Limits** (change with `PUT /remediation/config`): 10 actions per hour in total, 2 per machine per hour, 2 at once (an action counts as in flight for 5 minutes), 900 s cooldown per machine, all validated. A rule can tighten its own: `cooldown_secs`, `max_per_hour` and `breaker_failures` (see Rules).
6. **Circuit breaker.** A rule that sets `breaker_failures` also has its own count: after that many failures in a row of that rule (same definition of failure) the rule switches itself off (decision `engine`, code `rule_breaker`) and the engine keeps running. The engine-wide breaker below still counts every failure, so a per-rule value above the global one never fires first. After `breaker_failures` (default 3) failures in a row the engine switches itself off and records why. A failure is an action that could not be started, or an action after which the signal was still there `verify_after_secs` (default 600) later. An action that helped resets the count. Enabling again clears the breaker.
7. **Approval mode.** A rule with `approval_required: true` (restart, start, repair) creates an AI proposal (`Proposal`, source `policy`) instead of acting; a person approves it in the existing proposals flow. One proposal per episode.
8. **Idempotency.** Each action has a key `rule|namespace/machine|episode start|attempt`. The key is written to the state ConfigMap before the action runs, so a restarted veyron-api (or a new leader) never repeats it. The price is at-most-once: if the process dies in that window the action is not retried for that episode.
9. **Leader only.** The engine runs inside the snapshot-scheduler Lease loop (every 60 s), so one replica acts.

Every decision is a SOC audit event (`remediation-taken`, `-skipped`, `-would-do`, `-proposed`, `-failed`, `-verified`, `-deferred`, `-engine`) and a line in the history ConfigMap `veyron-remediation-history` (newest first, at most 200). Changes by a person (kill, enable, limits, rule saved or deleted) are SOC audit events too.

**Maintenance windows.** Before a live action the engine asks the same maintenance-window policy the stop, delete and migrate paths use (`maintenance_windows::evaluate`, scoped by the machine's namespace, labels and node). It covers `restart`, `start`, `repair` and `scale`; `notify` changes nothing and an approval proposal is only a request, so neither is held back.

- **Advisory** (the default policy mode): the action goes ahead and its decision carries a `warning` ("Outside its maintenance window ...").
- **Enforce:** an action outside an open window is not run. The decision is `deferred` with code `outside_window` and the detail "deferred: outside maintenance window. <next window>". It is not a failure, does not count toward the circuit breaker or any rate limit, uses no idempotency key, and is tried again on the next pass while the signal persists (so it acts once a window opens). The same deferral is recorded once per 30 minutes, not every pass.
- If the policy cannot be read the engine never blocks in advisory mode. In enforce mode an unreadable window list defers the action (`window_unreadable`), because acting would silently skip the policy.
- **Dry run and preview** record what they would defer ("Would be deferred: ..."); nothing runs.
- With no windows defined nothing is held and nothing is warned about.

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
cooldown_secs: 1800     # optional: minimum seconds between actions on one machine by this rule (60-86400)
max_per_hour: 2         # optional: at most 2 actions by this rule per hour, all machines (1-100)
breaker_failures: 2     # optional: this rule switches itself off after 2 failures in a row (1-100)
```

`trigger.kind`: `health_below {score, for_minutes}`, `phase_is {phases, for_minutes}`, `alert {reason, for_minutes}`. `action.kind`: `restart`, `start`, `repair`, `scale {policy}`, `notify {message?}`. Unknown fields are rejected. The three optional limits default to unset, which leaves behaviour as before (the global limits and cooldown). `max_per_hour` skips with code `rate_rule`. `restart` only applies to a machine that should be running and is not stopped; `start` only to one that should be running and is stopped; otherwise the decision is `skipped: not_applicable`.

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

Operations > Remediation: engine state, a large kill switch, enable (dry run, live with the typed confirmation), a "what would it do now" preview, the rules with enable/disable/delete and their own limits, and the decision log (deferred decisions and advisory window warnings included).

## Not built

- Per-rule limits are counts, not budgets across rules; there is no per-namespace limit.
- Maintenance windows do not hold `notify` or approval proposals; a person approving a proposal is not checked against a window by the engine.
- `scale` only runs an existing autoscaler policy; the engine does not judge whether scaling helped.
- Nothing here can delete, fence or migrate, by design.
