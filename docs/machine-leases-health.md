# Machine leases and the health score

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Lease annotations, `lease-*` CLI, API, console page and column | built | unit tests; role matrix test through the real router; **not run on a cluster** |
| Reaper (stop after expiry, audit, notify) | built | unit tests with a fake clock and a fake executor for every decision (expiry, protected, skipped namespaces, retry wait, delete opt-in); the stop, delete, audit and notification calls reuse existing code; **not run on a cluster** |
| Health score and repair suggestions | built | unit tests on Machine fixtures for every signal; **not run on a cluster** |

## Leases

A lease is two annotations on the Machine:

| Annotation | Meaning |
|---|---|
| `veyron.io/expires-at` | RFC 3339 time the lease ends |
| `veyron.io/lease-action` | `stop` (default) or `delete` |
| `veyron.io/lease-last-reaped` | written by the reaper: when it last tried, and what |

```
veyron --namespace dev lease-set demo --hours 8
veyron --namespace dev lease-extend demo --hours 4
veyron --namespace dev lease-show -A
veyron --namespace dev lease-clear demo
```

The reaper runs in the same leader-guarded loop as self-healing and power schedules (one `veyron-api` replica acts). Each pass it looks at every Machine that has `veyron.io/expires-at`. When the time has passed it:

1. writes `veyron.io/lease-last-reaped` first (the claim), so a failure is not retried for 10 minutes and a change of leader does not repeat it;
2. stops the machine (the same call as `veyron stop`), or deletes it;
3. audits the outcome (`vm.lease-stop`, `vm.lease-delete`) and sends it to the notification channels as `alert.triggered` (severity `warning`, or `critical` when it could not act).

It never acts on:

* a machine labelled `veyron.io/protected` (any value but `false`);
* a machine in `kube-system`, `kube-public`, `kube-node-lease`, veyron-api's own namespace, or a namespace listed in `VEYRON_LEASE_SKIP_NAMESPACES` (comma-separated). List infrastructure namespaces such as `fresh-1` there;
* a machine that is already stopped (for a stop lease), or whose lease cannot be read (reported as `invalid`).

Deleting is opt-in twice. Setting a lease that deletes needs an admin and `confirmDelete: true` (`--allow-delete` on the CLI). The reaper also only deletes when `VEYRON_LEASE_ALLOW_DELETE=true` is set on veyron-api; otherwise it stops the machine instead, says so in the audit entry and the lease list, and keeps the disk. Changing a lease's time does not change its action, so extending cannot turn a stop lease into a delete.

`VEYRON_LEASE_REAP_INTERVAL_SECS` (default 60, `0` turns the reaper off). The loop it runs in ticks every 60 seconds, so a shorter interval is not honoured. A machine that someone starts again after its lease ended is stopped again on the next pass: extend or clear the lease first.

API: `GET /machines/leases?namespace=all`, `PUT /machines/:ns/:name/lease` (`expiresAt` or `hours` or `minutes`; optional `action`, `confirmDelete`), `POST /machines/:ns/:name/lease/extend`, `DELETE /machines/:ns/:name/lease`. A lease is at most 366 days. The Machines list shows `lease_expires_at`.

## Health score

`GET /machines/health?namespace=all` (optionally `&name=`), `veyron machine-health [NAME] [-A] [--below N] [--explain]`. Each machine starts at 100 and loses points for what the cluster reports; every point has a reason.

| Signal | Points off |
|---|---|
| Phase Failed | 50 |
| Stopped but `powerState` is Running | 40 |
| Still Unknown or Pending after 10 minutes | 20 |
| Paused | 5 |
| FluxVM cannot control a running guest | 30 |
| A restart or resize failed and left it off | 25 |
| Conditions that are False (running machines only) | 10 each, up to 25 |
| Guest agent enabled but disconnected, or no address reported | 15 / 10 |
| OCI workload restarts, failing health check or start error | 5 per restart up to 20; 20 |
| No snapshot, newest older than 7 days, older than 30 days (not for sandboxes) | 10, 10, 15 |
| Warning events about the Machine in the last hour | 5 each up to 20 |

80 or more is healthy, 50 to 79 degraded, below 50 unhealthy. A machine stopped on purpose is not penalised for being stopped. A signal that could not be read (the snapshot list, the events) costs nothing and is listed in `notes`. Snapshot freshness uses disk snapshots and FluxVM checkpoints; Kairon S3 backups are not looked at.

Repairs are suggestions with the CLI command and API call: start, restart, read the events, `guest-status`, take a snapshot. They are text for a person to run; `automatic` is always `false` and nothing in this feature repairs anything.
