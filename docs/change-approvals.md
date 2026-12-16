# Change approvals and maintenance windows

**Not verified on hardware.** Everything here is covered by unit tests against a fake cluster and the
role-matrix test through the real router. It has not been run against a live cluster. The demo cluster
has one node, so migration is untested end to end.

Two features that work together:

* **Maintenance windows** say when disruptive changes are meant to happen, and answer "is a change
  allowed now?".
* **Change approvals** are a queue: a disruptive request is filed, a *different* Admin approves or
  rejects it, and an execute step re-checks everything before it runs.

Console: **Operations > Change approvals** and **Operations > Maintenance windows**.

## Maintenance windows

A window is one ConfigMap (`veyron-window-<name>`, label `veyron.io/type=maintenance-window`) in the
namespace veyron-api runs in. No database.

| Kind | Fields |
|---|---|
| recurring | `days` (mon..sun, empty means every day), `startTime` (`HH:MM`), `durationMinutes` (1 to 10080, may run past midnight), `timezone` (IANA name, e.g. `Asia/Kolkata`; daylight saving is followed) |
| oneoff | `startsAt`, `endsAt` (RFC 3339 with an offset, or `YYYY-MM-DDTHH:MM` read in `timezone`; at most 30 days) |

Optional scope (an empty scope covers everything): `namespaces`, `labels` (machine labels, all must
match), `nodes`. A scope that names labels or nodes does not cover a change whose machine is unknown.

**The rule.** A change is *allowed* when no enabled window covers it (nothing restricts it), or when at
least one covering window is open now. A window therefore only restricts what its scope covers; creating
one never locks out machines outside its scope.

### Policy

`GET/PUT /maintenance-windows/policy` (ConfigMap `veyron-window-policy`), **default `advisory`**.

* `advisory`: nothing is ever refused. A guarded call outside a window carries the response header
  `X-Veyron-Maintenance-Warning` and a log line.
* `enforce`: a guarded call outside every covering window answers **409 `OUTSIDE_MAINTENANCE_WINDOW`**
  with the next window (`nextWindow`). If the windows cannot be read while enforcing, the call answers 503
  rather than skipping the policy silently.

Guarded actions (one middleware, one route table; dry runs and previews are never guarded):

| Action | Route |
|---|---|
| stop a VM | `POST /vms/:ns/:name/stop` |
| delete a VM | `DELETE /vms/:ns/:name` |
| migrate a VM | `POST /vms/:ns/:name/migrate` |
| batch migration | `POST /migrations/batch` |
| guided restore | `POST /restore/start` |
| fence a node | `POST /fencing/nodes/:node/fence` |

Not guarded yet (so enforce does not cover them): the bulk `POST /vms/batch`, node drain, cordon and
reboot, restart. The refusal is audited like any failed call.

### API

| Route | Role |
|---|---|
| `GET /maintenance-windows` | ReadOnly: windows with `openNow`, the current and the next opening, the policy |
| `GET /maintenance-windows/check?namespace=&node=&label=k=v,k=v` | ReadOnly: is a change allowed now? open windows, next window, `wouldBlock` |
| `GET /maintenance-windows/:name` | ReadOnly |
| `POST /maintenance-windows`, `PUT/DELETE /maintenance-windows/:name`, `PUT /maintenance-windows/policy` | Admin |

### CLI

```
veyron --namespace veyron-system window-create sat-night --recurring --days sat --start 22:00 --duration 180 --timezone Asia/Kolkata
veyron --namespace veyron-system window-create freeze --oneoff --starts 2026-02-01T22:00 --ends 2026-02-02T02:00 --timezone Europe/Berlin --namespace-scope prod
veyron --namespace veyron-system window-list
veyron --namespace veyron-system window-check --target-namespace prod
veyron --namespace veyron-system window-policy enforce
veyron --namespace veyron-system window-delete sat-night
```

## Change approvals

Supported actions (each has an executor in Veyron): `vm.stop`, `vm.delete`, `vm.migrate` (optional
`targetNode`, `strategy` auto/live/cold). `vm.delete` is refused for a machine labelled
`veyron.io/protected`.

**Not implemented** (listed by `GET /change-requests/actions`, filing answers 501): `restore.start`,
`node.fence`, `migration.batch`, `vm.batch`, `node.drain`. Guided restore, fencing and batch migration
already have their own plan-hash flows; wiring them into approvals is not built.

### Flow

1. **File** (`POST /change-requests`, Write): action, machine, reason (required), optional planned window
   (`plannedStart`/`plannedEnd`, RFC 3339) and `expiryHours` (default 72, at most 720). Veyron reads the
   machine and stores a **preview** (uid, phase, power state, node, protected label, parameters) and its
   SHA-256 hash. With the window policy on `enforce`, a planned time outside every covering window is
   refused (409) at filing.
2. **Approve or reject** (`POST /change-requests/:id/approve|reject`, Admin). The caller must not be the
   requester (403). A rejection needs a comment. Only a pending, unexpired request can be decided.
3. **Execute** (`POST /change-requests/:id/execute`, Admin). A **dry run by default**: it returns the
   re-checks and `would_run`. To run: `{"dryRun": false, "confirm": "EXECUTE <id>"}`. The re-checks:
   approved and unexpired; inside the planned window if one was set (always enforced); the machine is
   unchanged (preview hash recomputed from the live machine); not protected (delete); and the
   maintenance windows (blocking only in `enforce`; in `advisory` the report warns). Any failure answers
   409 and nothing runs. The request is then claimed with a resourceVersion-conditional write, so two
   callers cannot both run it.
4. **Cancel** (`POST /change-requests/:id/cancel`): the requester or an Admin.

States: `pending`, `approved`, `rejected`, `cancelled`, `expired`, `executing`, `executed`, `failed`. A
pending or approved request past its expiry is `expired`: it is shown as expired immediately and a
leader-guarded worker (`VEYRON_CHANGE_SWEEP_SECS`, default 60, 0 disables) records the expiry. A request
found in `executing` after a crash is not retried; check the machine and file a new request.

### Audit and notifications

Every step writes a SOC audit event (`change.filed`, `change.approved`, `change.rejected`,
`change.cancelled`, `change.expired`, `change.execute` with success, failure or denied), with actor,
machine, request id and label `via=change-approval`. Each successful step is sent to the notification
channels (Settings > Channels) as an event named "Change request filed", "approved", "rejected",
"cancelled", "expired", "Change executed" or "Change failed". Delivery is best effort with a 10 second cap
and never changes the outcome.

### "A different Admin"

Veyron compares caller identities: the API key name, console user name, token subject, or `cli:<OS user>`
from the CLI. **Two people who share one API key are one caller to Veyron**, so give each approver their own
account. From the CLI the identity is the OS user name and is only as strong as access to the cluster
(anyone who can write ConfigMaps in the namespace can edit a request directly); use the API or console when
that separation matters.

### API

| Route | Role |
|---|---|
| `GET /change-requests[?status=]`, `GET /change-requests/:id`, `GET /change-requests/actions` | ReadOnly |
| `POST /change-requests`, `POST /change-requests/:id/cancel` | Write |
| `POST /change-requests/:id/approve`, `/reject`, `/execute` | Admin |

### CLI

```
veyron --namespace veyron-system change-request vm.stop --machine prod/db1 --reason 'kernel update OPS-12'
veyron --namespace veyron-system change-list --status pending
veyron --namespace veyron-system change-approve cr-1a2b3c4d --comment 'ok for Saturday'
veyron --namespace veyron-system change-reject cr-1a2b3c4d --comment 'not this week'
veyron --namespace veyron-system change-execute cr-1a2b3c4d                  # dry run
veyron --namespace veyron-system change-execute cr-1a2b3c4d --run --confirm 'EXECUTE cr-1a2b3c4d'
veyron --namespace veyron-system change-cancel cr-1a2b3c4d
```

## What is real, what is faked

* Real: ConfigMap storage, validation, window evaluation (including time zones and daylight saving),
  roles, the self-approval rule, the preview-hash re-check, expiry, audit events, notifications, the three
  executors (the same code the `/vms/...` routes use).
* Tested with fakes only: the whole flow against an in-memory store and a fake cluster; the middleware's
  route table; the console helpers. Not exercised on a live cluster or a second node.
* Not built: approvals for restore, fencing, batch migration, bulk machine actions and node drain;
  enforcement on the unguarded routes above; calendar export; per-request approver lists or multi-step
  approval.

## RBAC

ConfigMaps (get, list, create, patch, replace, delete) in Veyron's own namespace, which the API already has
for other features. No new Kubernetes permissions.
