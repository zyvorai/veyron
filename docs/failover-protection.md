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
