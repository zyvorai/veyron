# VM autoscaler

Veyron can change the size of a Kairon `MachineSet` (replica count) or one `Machine` (CPU and memory) from utilisation or a schedule. Policies are stored in the cluster, every decision is recorded, and nothing changes until a policy is switched from dry-run to enforce.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Policy CRUD (API, CLI `autoscale-*`, console page VM autoscaler), stored as ConfigMaps in the Veyron namespace | built | unit tests and a mocked Kubernetes API; not on a cluster |
| Decision engine (thresholds, step, cooldown, schedule windows, bounds) | built | unit tests with a fake utilisation source |
| MachineSet scale (patches `spec.replicas`) | built | not run against a live MachineSet |
| Machine hot-resize (grow only, through the same hot-plug as `POST /vms/:ns/:name/resize`) | built | not run against a live Machine |
| Utilisation from Prometheus (`kairon_machine_resource_usage`) | built, reuses the FinOps source | unit tests; not run against a live Prometheus |
| Predictive or trend scaling | **not built** | Only the average over the window is used, so nothing is extrapolated and no forecast is shown |
| Cost-aware scaling | **not built** | |

## How a policy decides

A policy targets either a MachineSet or a Machine (one policy per target).

**Signals.** CPU and memory utilisation of the target's Machines, averaged over `window_hours` (default 1) from Prometheus (`VEYRON_PROMETHEUS_URL` on veyron-api). CPU is percent of the vCPUs the Machine was given. Memory is the host memory held for the Machine over what it was given, which over-states what the guest needs; the CPU series is averaged since the Machine started, so a recent burst moves it slowly (see the notes in the FinOps source). These limits are the reason scale-down needs enough data: every Machine must have samples (at least 5) before replicas are removed.

A MachineSet's members are the Machines labelled `kairon.zyvor.dev/machineset=<name>`, the label Kairon puts on every replica.

**MachineSet.** Utilisation above `up_above` on any configured signal adds up to `max_step` replicas. Utilisation below `down_below` on every configured signal removes up to `max_step`. Replicas stay inside `min_replicas`..`max_replicas`. After a change, signal-driven changes wait `cooldown_secs` (default 300).

**Schedule windows** (MachineSet only, UTC). A window has days, `start`, `end`, and a floor (`min_replicas`) and/or a ceiling (`max_replicas`). While a window is active it raises the minimum or lowers the maximum. A ceiling of 0 switches the set off outside business hours; a floor keeps capacity up during them. Windows past midnight (`22:00` to `06:00`) belong to the day they start on. Windows are applied at once: they ignore the cooldown and the step, and they need no metrics. If two active windows contradict each other the decision is blocked, not guessed.

**Machine.** Only grows. When utilisation is above `up_above`, the Machine gets `max_step` vCPUs and/or `memory_step` more, never past `max_cpus` / `max_memory` and never past the `maxCpu` / `maxMemory` the Machine was created with. Kairon can only hot-add inside those ceilings, so a policy for a Machine created without them is refused when it is created, with that reason. Low utilisation never shrinks a Machine: shrinking needs a restart, which the autoscaler does not do (resize it yourself with mode `cold`). A tenant budget is checked by the same hot-plug path.

**No utilisation source.** With no `VEYRON_PROMETHEUS_URL`, or a Prometheus with no `kairon_machine_resource_usage` samples, a signal policy does nothing and says so: `evaluate` answers `503` with the reason and the decision, the CLI prints it, and the console shows a banner. Schedule floors and ceilings still work.

## Modes

- `dry-run` (default): the worker records what it would do (`would-apply`) and changes nothing.
- `enforce`: the worker applies the change, writes a SOC audit event (`autoscaler.scale` or `autoscaler.resize`, actor `autoscaler/<policy>`, visible under SOC audit) and sends it to the notification channels as an `alert.triggered` event with source `autoscaler` (severity `info` for an action, `warning` for a failure or a blocked policy). Channels need the usual `alert.triggered` subscription and a severity at or below the event's.

A paused policy is not evaluated or recorded. Run one veyron-api replica: the cooldown is read from history, which two workers would both write.

## History

`GET /autoscaler/history` returns, newest first, up to 50 entries per policy: time, mode, action, reason, the inputs (current size, utilisation with how many Machines had data and the source, thresholds, allowed range, active windows, cooldown left), outcome (`would-apply`, `applied`, `failed`, `blocked`) and detail. A situation that has not changed is not recorded again, and cooldown waits are not recorded. It is stored in the ConfigMap `veyron-autoscaler-history`.

## API

All under `/api/v1` (and `/api/v1/veyron`). Reads are open to every role; writes are Admin.

| Route | |
|---|---|
| `GET /autoscaler/status` | whether utilisation can be read, worker interval, limits |
| `GET /autoscaler/policies`, `POST /autoscaler/policies` | list, create (the target must exist; Machine targets must be hot-resizable) |
| `GET/PUT/DELETE /autoscaler/policies/:name` | show, replace (the target cannot change), delete with its history |
| `GET /autoscaler/policies/:name/evaluate` | dry-run decision with the numbers used; changes and records nothing; `503` when a signal policy has no utilisation |
| `POST /autoscaler/policies/:name/pause` | body `{"paused": true}` (default) or `false` to resume |
| `GET /autoscaler/history?policy=&limit=` | decisions |

Policy body: `name`, `mode`, `target {kind: MachineSet|Machine, namespace, name}`, `min_replicas`/`max_replicas` (MachineSet), `max_cpus`/`max_memory`/`memory_step` (Machine), `cpu`/`memory` `{up_above, down_below}`, `window_hours`, `cooldown_secs`, `max_step`, `schedule` (list of windows). Unknown fields are refused.

## CLI

```
veyron --namespace veyron-system autoscale-create web --machineset web --target-namespace default \
  --min 2 --max 8 --cpu-up 70 --cpu-down 20 \
  --window "name=business days=mon-fri start=08:00 end=18:00 min=4"
veyron --namespace veyron-system autoscale-evaluate web
veyron --namespace veyron-system autoscale-list | autoscale-show web | autoscale-history --policy web
veyron --namespace veyron-system autoscale-pause web [--resume]
veyron --namespace veyron-system autoscale-delete web --yes
```

`--namespace` is the namespace veyron-api runs in. `autoscale-evaluate` reads Prometheus from this shell, so set `VEYRON_PROMETHEUS_URL` there too.

## Settings

| Variable | Default | |
|---|---|---|
| `VEYRON_AUTOSCALER_INTERVAL_SECS` | 60 | worker interval; `0` turns the worker off |
| `VEYRON_PROMETHEUS_URL` | unset | utilisation source (see FinOps) |

## Relation to other autoscaling

- This replaces an unwired in-memory module (`src/autoscaler/`, KubeVirt VMs with made-up cost constants) and an API route that listed Kubernetes HorizontalPodAutoscalers; HPAs are shown on their own page (`/hpa`).
- Kairon has its own fleet object `autoscalers` (`fleet.kairon.zyvor.dev`, see [kairon-ops](kairon-ops.md)). Do not point both at the same MachineSet.

## Hardware

Nothing here needs more than one node, but none of it has been run against a live MachineSet, Machine or Prometheus yet. Treat it as unverified on a cluster until that has been done.
