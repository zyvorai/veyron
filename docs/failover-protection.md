<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Failover check and protection report

[Docs home](README.md) · [Console coverage](console-coverage.md) · [Operations](operations.md)

Two read-only reports. Neither changes anything in the cluster.

## Failover check (lose-a-node what-if)

If a node failed, could every running machine on it restart on another node?

- API: `GET /api/v1/failover/headroom` (every node) or `?node=NAME`
- CLI: `veyron failover-check [--node NAME] [-o json|yaml]`
- Console: Compute, Failover check

Per node you get one verdict per running machine: `restartable` (with the node the plan puts it on) or
`blocked` with a reason code: `no_other_node`, `pinned` (`spec.nodeName`), `passthrough_device` (device
claims), `node_selector`, `architecture`, `taint`, `local_storage` (a volume on a local or hostPath
PersistentVolume that lives on the failed node), `cpu` or `memory`. The fleet totals give free CPU and
memory and an N+1 answer: yes only if losing any single node leaves every running machine restartable.

How the numbers are made: surviving nodes are Ready and schedulable; free capacity is allocatable minus the
requests of the machines already running there (1 vCPU per core, no overcommit); machines are placed
biggest memory first, each placement using up capacity for the next.

Not evaluated, and said so on the machine: affinity, anti-affinity and topology spread. Not checked:
whether a device claim could be met on another node (such machines are reported as blocked), attach limits
and network reachability. Reading PersistentVolumes needs the `persistentvolumes` get/list/watch rule that
the manifests, the Helm chart and `deploy-k8s-remote.sh` now carry; without it the report says storage
locality is unknown and does not check local volumes.

On a single node the answer is "no other node: nothing can restart".

**Verification: logic verified with fixtures, not on a multi-node cluster.** The unit tests cover single node,
spare capacity, CPU and memory shortages, sequential placement, selectors, architecture, taints and
tolerations, local storage, pins, devices, cordoned and not-ready nodes. The live demo host has one node.

## What-if capacity planner

"Can I add 20 machines of this template?" and "can I drain node X for patching?" Read-only; nothing is
created, moved or cordoned.

- API: `POST /api/v1/capacity/what-if` (ReadOnly role: it is a POST only because it has a body, and it changes nothing)
- Console: Compute, Failover check, "What if?" card

Request (at least one of the three):

```json
{
  "additions": [{"template": "ubuntu-24.04", "count": 20}, {"cpu": 4, "memory_gib": 8, "disk_gib": 100, "count": 3}],
  "drain": ["node-a"],
  "cordon": ["node-b"]
}
```

An addition is a template or explicit `cpu` and `memory_gib` (not both); `count` defaults to 1 and may be 0;
at most 500 per line and 1000 per request. Unknown nodes answer 404, a bad addition 422.

There is no second placer. The machines on a drained node, and then the added machines, are placed by the
same biggest-memory-first simulation as the failover check (`failover_headroom::node_loss`): they are
treated as the machines of a node that failed and restart on the surviving nodes. Nodes that are cordoned or
drained are not targets; a drain happens first, so the machines it moves use capacity the additions then
lack. The N+1 answer after the change is the failover check's own (`assess`) over the resulting state, with
drained nodes left out of the count and cordoned nodes still counted (they still run machines).

Response: `fits` (every addition placed and every running machine on a drained node moved), `summary`,
`drain` (per machine: moved, or blocked with the reason code), `additions` (requested, placed, unplaced, and
per added machine the node or the blocking reason), `n_plus_1_before` and `n_plus_1_after`, free CPU and
memory before and after, `cost`, `notes`, `blind_spots`, `basis` and `verification`.

Cost: Veyron has no embedded list-price table. The only rates it has are the `VEYRON_PRICE_*` settings
(`src/finops/pricing.rs`). When none is set, `cost.status` is `no_list_price` and no figure is given; the
built-in reference rates are not treated as a list price. When they are set the monthly cost of the requested
machines, and of those that fit, is computed from them (vCPU-hours and memory GiB-hours over 730 hours, plus
disk GiB-months when a disk size is known). Moving machines off a drained node changes no cost.

Blind spots, the same as the failover check's: affinity, anti-affinity and topology spread; whether a device
(GPU, SR-IOV) claim could be met on another node (existing machines with one are reported blocked when they
would move; an added machine cannot ask for one); storage-class attach limits and network reachability. NUMA
placement, CPU pinning and hugepages are not evaluated either, and disk size is not placed against storage
capacity. Only running machines count as load, and a drain does not move stopped ones. Added machines are
assumed to have no node selector, tolerations, architecture or volumes, so a node with a `NoSchedule` or
`NoExecute` taint is not a target for them.

The Patch Center plan does not call this yet; a drain request here is shaped so it could.

**Verification: unit tests on fixtures only; not run on a cluster, not called over HTTP against a live API.**
The tests cover fit and no fit, partial fit, the exactly-full boundary, count 0, a drain that strands a
machine (and one that fits but breaks N+1), a pinned machine, the only node, cordoned nodes, a drain using
capacity the additions then lack, unknown nodes, no list price and configured rates, template sizing, and
that a drain gives the same verdicts as the failover check.

## Protection report

For each machine: is it protected?

- API: `GET /api/v1/reports/protection?namespace=all&max_backup_age_hours=48`; add `&format=csv` for CSV
- CLI: `veyron -n all protection-report [--max-age-hours 48] [-o table|json|yaml|csv]`
- Console: Storage and network, Protection report (Export CSV / Export JSON)

Sources, all existing readers: Kairon `MachineBackup`s, backup schedules (`MachineBackupPolicy`), disk
snapshots and checkpoints, and the self-healing policy. Velero backups are not read.

Rating: `protected` = a successful backup within the age limit and an active schedule with no reported
problems. `unprotected` = no backup, no snapshot and no active schedule (all read successfully). Anything
else is `at_risk`, with the reasons listed. If a source cannot be read its field is `unknown`, it is never
counted as "none", and the rating is `unknown` when nothing could be read. Self-healing is shown and noted
but does not change the rating, since it restarts a machine rather than keeping a copy. A schedule's last
backup counts for a machine only when the schedule covers that machine alone.

**Verification: unit tests with fixtures; not yet run against the live cluster.**
