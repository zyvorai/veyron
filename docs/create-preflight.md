# Create preflight

`POST /api/v1/vms/preflight` (Write role, like `POST /vms`; read-only, creates nothing) tells the create form what the machine would run into before it exists. The console shows the answer as a small panel in the create sheet, refreshed 600 ms after the form stops changing. Warnings never disable Create.

## Request

The sizing inputs of `POST /vms`, plus an optional pin:

```json
{"namespace":"default","template":"ubuntu-24.04","cpus":2,"memory":"4Gi","disk_size":"30Gi","node":"worker-1"}
```

Size comes from `cpus` + `memory`; otherwise a built-in `instance_type` (custom instance types are not resolved); otherwise the template's defaults. Explicit `cpus` or `memory` override either. If no size can be found the answer is `422 SIZE_UNKNOWN`: nothing is guessed. `disk_size` falls back to the template's first disk.

## Answer

* `nodes[]`: per node `fits` and `reasons[]` (`NOT_READY`, `CORDONED`, `MAINTENANCE`, `NOT_ENOUGH_CPU`, `NOT_ENOUGH_MEMORY`, `NOT_PINNED_NODE`), each with a plain message. Room is the figure the guided restore uses: allocatable minus the sizes of Machines assigned to the node that are meant to be on. `nodes` is `null` when the nodes cannot be read.
* `quotas[]`: for every ResourceQuota in the namespace (this includes a Veyron tenant's `tenant-quota`), the CPU, memory and machine-count limits with `hard`, `used`, `requested`, `remaining` and `fits`. A request that lands exactly on the limit fits. Usage is Kubernetes' figure raised to the Machines' total, as on the Quotas page. A Kairon `MachineQuota` is not read.
* `cost`: a monthly estimate (730 h) from the rates set in `VEYRON_PRICE_CPU_HOUR`, `VEYRON_PRICE_MEMORY_GIB_HOUR`, `VEYRON_PRICE_STORAGE_GIB_MONTH`. When none is set the answer is `available:false` with "No list price". The built-in reference rates of the Costs page are placeholders and are deliberately not turned into a number here. This repository has no embedded price table (`prices/*.json`), so there are no cloud list prices.
* `notes[]` and `verified`.

## Limits

GPU, device claims, node affinity, taints, node labels and architecture are not evaluated. The answer is the cluster as it is at that moment, not a reservation; Kairon's scheduler still decides. Tests are unit tests on fixtures only; this has not been run against a cluster.
