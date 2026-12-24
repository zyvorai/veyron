# Off-hours scheduler for Machines

Stops a Machine outside a weekly window and starts it when the window opens, so dev and test VMs do not run overnight.

## What already existed

* **Power schedules** (`/power-schedules`, `src/api/handlers/power_schedules.rs`) fire one start or stop at a clock time on chosen weekdays, per VM, stored as ConfigMaps. They do not check `veyron.io/protected`, have no preview and keep no notion of "inside the window".
* **Lease reaper** (`docs/machine-leases-health.md`) stops a Machine once, when `veyron.io/expires-at` passes.
* MachineSet windows (`src/autoscaler/worker.rs`) are UTC only and apply to sets.

This feature is the window view for single Machines. It reuses the lease reaper's protection label, skipped-namespace list, and `power::stop`/`power::start`, audit (`power::report`) and notification dispatch. Do not give the same Machine both a power schedule and this annotation: they will fight.

## Annotation

```
veyron.io/schedule: "days=mon-fri;from=08:00;to=19:00;offset=330"
```

* `days`: `mon,wed,fri`, a range `mon-fri` (may wrap, `fri-mon`) or `daily`. A window belongs to the day it opens on.
* `from`, `to`: `HH:MM`. If `to` is not after `from` the window runs past midnight (`days=fri;from=22:00;to=06:00` covers Friday 22:00 to Saturday 06:00).
* `offset`: minutes east of UTC, -840 to 840, default 0.

**Time zones: a fixed UTC offset only.** There is no zone database, so the window does not follow daylight saving. Change `offset` when the clocks change.

## Behaviour

* Outside the window and running: stopped (same call as `veyron stop`). A Machine started by hand outside its window is stopped again within a minute; remove the annotation or label it protected to keep it up.
* The window opens: started, but only in the first 10 minutes of the window. A Machine someone stopped by hand at noon stays stopped.
* Ten minutes before the window closes on a running Machine, one notice goes to the notification channels and the audit log. That is the only grace period: the stop itself happens at the closing time. Nothing waits for logged-in users or running work.
* Never touched: a Machine without the annotation, labelled `veyron.io/protected` (any value but false), in `kube-system`, `kube-public`, `kube-node-lease`, veyron-api's namespace or `VEYRON_LEASE_SKIP_NAMESPACES`, or with an unreadable annotation (reported in the preview).
* Every action is audited as `offhours-stop`, `offhours-start` or `offhours-notice`, and stops and notices are sent to the notification channels (`source: veyron-offhours`). The annotations `veyron.io/schedule-last` and `veyron.io/schedule-noticed` record the claim written before acting, so a failure or a change of leader does not repeat it at once (a failed stop is retried after 10 minutes).
* The worker runs in the leader loop and is **off unless `VEYRON_OFFHOURS_ENABLED=1`** is set on veyron-api.

## Preview (dry run)

`GET /api/v1/machines/schedules?namespace=all` (read-only role) lists each annotated Machine and what the worker would do now (`stop`, `start`, `notice`, `nothing`, `skip`, with a reason). It changes nothing and works whether or not the worker is enabled; the reply says `worker_enabled`.

## Not built

No API, CLI or console control to set the annotation (use `kubectl annotate machine ...`), no per-machine pause, no zone database, no waiting for guest activity.

## Testing

Unit tests on fixtures only (window boundaries, midnight wrap, day lists, offsets, protected and skipped machines, already in the desired state, retry and heads-up dedupe, preview). The worker, the HTTP route and the notification and audit calls were not run against a cluster.
