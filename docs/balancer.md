<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Balancer (DRS-style)

[Docs home](README.md) · [Operations](operations.md) · [Console coverage](console-coverage.md)

The balancer compares how loaded each node is, scores how uneven the cluster is, and suggests Machine
moves that even it out. It suggests first. An optional `auto` mode applies moves on its own, one per
cooldown.

**Verification level: logic verified with fixtures, not on a multi-node cluster.** The scoring, the
safety rules, the rate limits and the stop-on-failure rule are unit tested against fake node and
Machine fixtures. The demo cluster has one node, where the balancer reports "One node: nothing to
balance" and suggests nothing. No move has been run on real hardware. The same label appears in the API
responses, the CLI output and the console page.

## How load is measured

- Memory: the sum of the memory sizes of the node's running Machines against the node's allocatable memory.
- CPU: the sum of the Machines' vCPUs against allocatable CPU. When `VEYRON_PROMETHEUS_URL` points to a
  Prometheus that scrapes kairon-node, a Machine's measured cores (its average since it started) replace its
  vCPUs, so a node full of idle VMs reads as idle. That average reacts slowly to bursts. Without Prometheus
  the status says so and only requests are used.
- A node's load is the larger of its CPU and memory ratio. The imbalance score is the standard deviation of
  those loads over the nodes that may take part (ready, schedulable, not in maintenance), in percentage
  points. Suggestions start when the score reaches the threshold (default 15).

## What is never suggested

A Machine is skipped, and listed with the reason, when it is not running, has lost its control socket, holds
passthrough devices, uses node-local storage (a PVC with a `local`/`hostpath` storage class or a selected
node), is pinned to a node (`spec.nodeName` or a hostname selector), has a migration in flight, has a
`veyron.io/protected` or `veyron.io/do-not-move` label or annotation, has a `veyron.io/lease` or
`veyron.io/expires-at` label or annotation, sits in `kube-system`, `veyron-system` or an excluded
namespace, or carries an excluded label. A move is never suggested if it would take the target past 85% of
its CPU or memory, or if it does not improve the score by at least half a point.

## API

| Route | Role | What |
|---|---|---|
| GET `/balancer/status` | read-only | per-node CPU, memory and load, the score, settings, recent moves, auto state |
| GET `/balancer/suggestions` | read-only | ranked moves (id, reason, expected improvement, safety checks) and skipped Machines |
| POST `/balancer/suggestions/:id/apply` | admin | one move through the normal migration path |
| POST `/balancer/settings` | admin | `mode` (`off`, `suggest`, `auto`), `threshold`, `cooldown_minutes`, `max_moves_per_hour`, `excluded_namespaces`, `excluded_labels`, `resume` |

Apply defaults to a dry run. A real move needs `{"dry_run": false, "confirm": "<id>"}`. The suggestion is
looked up again at that moment, so an old id answers 404 when load has changed. Settings are stored in the
ConfigMap `veyron-balancer` and move history in `veyron-balancer-state`, both in `veyron-system`.

With mode `off` the status still shows load but no moves are proposed.

## Auto mode

A worker in veyron-api (interval `VEYRON_BALANCER_INTERVAL_SECS`, default 60, 0 disables it) starts at most
one move when the mode is `auto`, the cooldown has passed, fewer than `max_moves_per_hour` moves happened in
the last hour, and the previous migration has finished. It takes the first suggestion. Any failure (the
migration cannot start, ends failed or cancelled, or disappears) stops automatic moves until an admin
resumes them (`POST /balancer/settings {"resume": true}` or `veyron balancer-settings --resume`). Each move
and each stop is a SOC audit event (`balancer.move`, `balancer.halt`, `balancer.settings`). Manual applies
ignore the cooldown but are counted in the history. Run one veyron-api replica: two workers would each act.

## CLI

```
veyron --namespace veyron-system balancer-status [-o json]
veyron --namespace veyron-system balancer-suggest [-o json]
veyron --namespace veyron-system balancer-apply <id>                 # dry run
veyron --namespace veyron-system balancer-apply <id> --execute --yes
veyron --namespace veyron-system balancer-settings --mode suggest --threshold 12 --exclude-namespaces prod
veyron --namespace veyron-system balancer-settings --resume
```

The console page is Infrastructure > Balancer.
