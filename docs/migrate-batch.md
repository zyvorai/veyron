# Batch live migration

Move many Machines at once with a dry run, a plan-hash confirmation, a concurrency limit, abort, restart-resume and a rollback record. It builds on Veyron's single-Machine migration (`veyron migrate`, `POST /vms/:ns/:name/migrate`) and Kairon's `MachineMigration`.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Selecting Machines (names, labels, source node), per-Machine verdicts, target capacity, plan hash | built | unit tests with a fake cluster |
| Start with the plan hash (409 when the fleet changed), concurrency limit, abort, per-Machine result, rollback record | built | unit tests with a fake cluster and fake store |
| Resume after a restart (record in a ConfigMap, adoption of a migration that was started but not recorded) | built | unit tests with a simulated crash; not run through a real restart |
| Real `MachineMigration`s, real node capacity | built | **not verified on hardware**: the demo cluster has one node. The API, CLI and console say `verified: "mock-only"`. |
| Automatic rollback | **not built** | the record names the source node and the command to move a Machine back; an operator runs it |

Run a dry run on a real two-node cluster before trusting it, and start with one Machine.

## Flow

1. **Plan (dry run)**: `POST /api/v1/migrations/batch/plan` (Write role). Nothing is created. Each Machine gets `ok` or `blocked` with reasons, and a target node. The response has a `plan_hash`.
2. **Start**: `POST /api/v1/migrations/batch` (Admin) with the same selection and `plan_hash`. The server plans again; if the hash differs (a Machine moved, stopped, appeared or disappeared, a node lost room) it answers `409 PLAN_CHANGED` with the new plan and starts nothing. Without a hash: `400 PLAN_HASH_REQUIRED`. Only one batch runs at a time (`409 BATCH_ACTIVE`).
3. **Watch**: `GET /api/v1/migrations/batch` and `GET /api/v1/migrations/batch/:id`.
4. **Abort**: `POST /api/v1/migrations/batch/:id/abort` (Admin). No new migrations start; those already running finish. The batch ends `aborted`.

Request body (plan and start):

```json
{ "machines": ["prod/web-1", "prod/web-2"], "strategy": "live", "concurrency": 2, "target_node": "node-b", "plan_hash": "..." }
```

Select with `machines`, or with `labels` (all must match) and/or `source_node` (`namespace` narrows it), not both. `target_node` is optional: without it each Machine goes to the node with the most free memory, and the plan claims that memory so a batch cannot overbook a node (a target keeps 10% of its free memory unclaimed, the same rule as node maintenance). Unknown fields are refused. Up to 200 Machines per batch.

## What is refused

| Code | Meaning |
|---|---|
| `NOT_RUNNING` | the Machine must be running |
| `DEVICE_CLAIMS_NOT_MIGRATABLE` | passthrough devices cannot live-migrate; use `strategy: "cold"` |
| `PINNED_TO_NODE` | `spec.nodeName` pins it |
| `CONTROL_LOST` | the runtime control socket is gone |
| `MIGRATION_IN_FLIGHT` | it already has an active migration |
| `NO_CAPACITY`, `TARGET_UNAVAILABLE`, `SAME_NODE` | no node (or not the requested one) can take it |
| `MACHINE_NOT_FOUND`, `DELETING`, `NODE_UNKNOWN` | self-explanatory |

Strategies other than `live`, `auto` and `cold` are refused with 400 (Kairon has no others). Tuning such as post-copy or bandwidth caps is not available in a batch; use `veyron migrate` for one Machine. Blocked Machines stay in the batch record as `skipped`; a Machine that is no longer eligible when its turn comes is marked `failed` and the batch carries on.

## Where the state lives

Each batch is a ConfigMap `veyron-migbatch-<id>` (label `veyron.io/type=migration-batch`) in the namespace veyron-api runs in. A worker in veyron-api advances running batches every 5 seconds (`VEYRON_BATCH_MIGRATION_INTERVAL_SECS`, `0` turns it off), so a restarted veyron-api resumes. Before starting a migration it re-reads the Machine (still running, still on the planned node, still eligible). A migration created just before a crash is adopted by the next pass, so no Machine is migrated twice. Run one veyron-api replica. Finished batches are kept; delete the ConfigMaps to clean up.

## Rollback record

Every Machine that had a migration started carries `rollback`: the node it came from (`migrate_back_to`), where it was sent, and the command, for example `veyron migrate web-1 --namespace prod --target-node node-a`. It is kept for failed migrations too, because the outcome of a failed live migration can be ambiguous: check where the Machine runs first.

## CLI

State lives in the cluster, so pass `--namespace` (the namespace veyron-api runs in, usually `veyron-system`).

```
veyron --namespace veyron-system migrate-batch-plan --source-node node-a --target-node node-b
veyron --namespace veyron-system migrate-batch-run  --source-node node-a --target-node node-b --plan-hash <hash>
veyron --namespace veyron-system migrate-batch-status [<id>]
veyron --namespace veyron-system migrate-batch-abort <id>
```

## Console

Compute > Batch migration: dry run form, the plan with verdicts, Confirm and start (admin), per-Machine results with rollback commands, Abort.

## Roles

Plan: Write. Start and abort: Admin. List and show: read-only.
