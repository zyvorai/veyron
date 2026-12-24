# Disaster recovery plans

A DR plan names a set of Machines, how much data you accept losing (RPO), how long you accept being down (RTO), the order to bring them back in, and the backup source it relies on. Veyron checks the plan against real backups, schedules and restore tests, can restore-test it into throwaway copies and measures how long that takes, and writes a failover and a failback checklist from it.

**Veyron never runs a failover or a failback.** The runbook is a checklist; a person does every step.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Plan CRUD (API, `veyron dr-plan-*`, console), ConfigMap storage | built | unit tests; role matrix test through the real router; **not run on a cluster** |
| Readiness (pass / fail / unknown per machine, with reasons and numbers) | built | unit tests on fixtures; **not run on a cluster** |
| Restore test into a throwaway copy, measured time to ready, cleanup | built | unit tests against a fake cluster (success, failed restore, timeout, never-ready, cleanup failure, taken name); **not run on a cluster** |
| Failover and failback runbook | built, plan-only | unit tests; nothing is executed |
| Notification when readiness turns failing | built | unit tests of the transitions; delivery reuses the alert channels; **not run on a cluster** |
| Automatic failover or failback | **not built** | by design |
| Velero backups as a backup source | **not built** | not read; `backupSource` only accepts `machine-backup` |
| Comparing a schedule's interval with the RPO | built | unit tests on fixtures; **not run on a cluster**. It compares the schedule's interval, not how long a run takes (Kairon does not report that), so the real worst case can be longer |

The old `src/dr/` module (in-memory plans, replication, HA and failover types that nothing called and that stored nothing) was deleted. The new code does not reuse it.

## A plan

One ConfigMap `veyron-drplan-<name>` in the namespace veyron-api runs in, labelled `veyron.io/type=dr-plan`.

```
veyron --namespace veyron-system dr-plan-create web --machine-namespace prod --machines web-1,db-1 \
    --rpo-minutes 1440 --rto-minutes 60 --tier db=db-1 --tier web=web-1 \
    --check 'web=Open the home page' --backup-schedule nightly
```

* **Machines:** a label selector and/or names, in one namespace (same rules as a machine group).
* **RPO / RTO:** minutes. The newest successful backup must be younger than the RPO. The measured time to ready of a restore test is held against the RTO.
* **Tiers:** the start order. Each tier has machines, whether to wait for ready (default yes) and for how long (default 600 s), and plain post-check lines. Machines in no tier come last in the runbook.
* **Backup source:** Kairon `MachineBackup`. An optional `backupSchedule` names the schedule that must cover every machine.
* **restoreTestDays:** a passed restore test counts for this long (default 30).

`GET/POST /dr/plans`, `GET/PUT/DELETE /dr/plans/:name`. Creating and editing needs write access; deleting (which also deletes the recorded tests) needs an admin.

## Readiness

`GET /dr/plans/:name/readiness`, `veyron dr-readiness <name>`. Per machine, each check is `pass`, `fail` or `unknown`, with the reason:

| Check | Pass when |
|---|---|
| `exists` | the machine exists |
| `backup` | the newest successful backup is younger than the RPO (the reason gives its age) |
| `offnode` | the newest backup is not stored on one node only (Kairon reports `Node <n>` for a local copy; object storage and Atlas pass; an unreported location is unknown) |
| `schedule` | an unsuspended backup schedule covers the machine, reports no problems, and is the named one when the plan names one |
| `schedule_rpo` | that schedule backs up at least as often as the RPO allows. A backup every N minutes can lose N minutes of data, so N must not be more than the RPO (the reason gives both numbers and what to set). With several active schedules the most frequent counts. `unknown`, never a guess, when schedules could not be read, no active schedule covers the machine, or the schedule reports no interval |
| `restore_test` | a restore test of this machine passed within `restoreTestDays` (none recorded is a fail) |
| `rto` | the measured time of the last passed test is within the RTO (no measurement is unknown) |

Plus plan checks: the plan has machines, and tiers only name machines in the plan. A source Veyron could not read makes its checks `unknown`, never `pass`; the plan is only `pass` when everything is `pass`.

## Restore test

`POST /dr/plans/:name/test`, `veyron dr-test <name>`. A **dry run unless** `"dryRun": false` (`--apply`), and a real run also needs `"confirm": "<plan name>"` and an admin. It answers 202 and carries on in the background, one machine at a time; `GET /dr/plans/:name/runs` (`veyron dr-runs`) shows progress and history (the newest 20 runs are kept).

Kairon restores a backup's disks into an existing, Halted machine. So for each machine the test:

1. creates `drtest-<plan>-<n>`: a copy of the source's spec on the same node, with a new MAC and no port forwards, labelled `veyron.io/dr-test=<run>`; waits for it to run, then halts it (`prepareSeconds`);
2. creates a `MachineBackupRestore` of the newest successful backup targeting the copy and waits for it (`restoreSeconds`);
3. powers the copy on and waits until it is ready: phase Running, and a guest IP when the source reports one (`startSeconds`);
4. records `measuredRtoSeconds` = restore + start, deletes the restore object and the copy, and checks the copy is gone.

The live machine and its backups are only read. Only copies carrying this run's label and the `drtest-` prefix are ever deleted. If a copy cannot be deleted the run says so and lists it; leftover copies block the next test until you delete them. A run still `running` after six hours reads as `interrupted` (its process went away).

A machine is **refused**, with the reason, when Kairon cannot restore it this way or a copy could not be isolated: boot-from-volume machines, a non-FluxVM backend, a backup stored on another node than the machine, data disks or device claims (a copy would share them), networking other than user-mode (a copy would join the live machine's network), extra interfaces, sandbox machines, or no successful backup.

The measured number is one real measurement on this cluster. It leaves out creating the empty copy and any time a person would take to decide and act. Nothing is estimated; a failed test records no time. A test needs spare CPU and memory on the machine's node for the copy; if there is not enough, it fails by timeout and says so.

## Runbook

`GET /dr/plans/:name/runbook`, `veyron dr-runbook <name>`. A numbered failover checklist (declare, make sure the originals cannot run twice, check the newest backups, then each tier: restore and start, wait for ready, the plan's post-check lines, then confirm and record the time) and a failback checklist (confirm the original side is healthy, take fresh backups, stop the recovered machines last tier first, restore and start in tier order, check, retire the copies). The response says `mode: plan-only`.

## Notifications

A worker (default every 300 s, `VEYRON_DR_WATCH_INTERVAL_SECS`, `0` turns it off) works out each plan's readiness and sends one notification to the notification channels when a plan turns failing, and a resolved one when it recovers or the plan is deleted. `unknown` changes nothing. A plan whose backup schedule runs less often than its RPO (the `schedule_rpo` check) turns failing when Veyron is upgraded to a version that has this check, so it sends that notification once even though nothing about the cluster changed. What was announced is kept in the ConfigMap `veyron-dr-notify-state`. It runs only on the replica holding the snapshot-scheduler Lease; with `VEYRON_SCHEDULER_LEASE_DISABLED=1` it assumes a single veyron-api replica, as the alert notifier does.

## RBAC

No new permissions: plans and runs are ConfigMaps, and the test creates and deletes Machines and MachineBackupRestores, all already covered by the existing ClusterRole in `deploy/k8s.yaml`, the Helm chart and `scripts/deploy-k8s-remote.sh`.
