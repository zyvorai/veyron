# Guided restore

Restore a Kairon backup or disk snapshot into a **new** Machine, with a preview first and a server-side re-check at start. It is built on Kairon's own restore objects (`MachineSnapshotRestore`, `MachineBackupRestore`); Veyron has no Velero reader, so cluster-object restores are not part of it (see the Velero page).

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Preview: what is created, what exists, blockers, warnings, preview hash | built | unit tests with a fake cluster |
| Start with the hash, re-preview on the server, 409 with the fresh preview on a blocker or a changed hash | built | unit tests with fakes (blocker, changed hash, missing hash) |
| Phases and timestamps, audit events, notification at the end, restart-resume (record in a ConfigMap) | built | unit tests with fakes; the notification path is the Wave 1 channel code, not run end to end |
| Snapshot source: Kairon creates a claim per volume and a new Machine (`restore_snapshot`, the existing mechanism) | built | **not verified on hardware** |
| Backup source: a new halted Machine built from the source's settings, then a `MachineBackupRestore` with `machineName` set to it | built | **not verified on hardware**. Kairon documents `machineName` as the restore target; whether it accepts a never-started Machine on the node that holds the backup has to be seen on the demo host |
| Abort | best effort | see below |

All responses say `verified: "mock-only"`. A real restore into a throwaway `nc-restore-*` Machine on the demo host is the next step.

## Rules

- A restore always creates a new Machine. If the name is taken the preview blocks (`TARGET_EXISTS`); choose another. Nothing is restored over an existing Machine, running or not.
- A VM-state checkpoint is refused (`IN_PLACE_ONLY`): Kairon restores those over the running Machine. Use the Snapshots page for that, knowingly.
- The new Machine goes into the namespace of the backup or snapshot (`CROSS_NAMESPACE` otherwise): Kairon restores claims and disks there.
- A backup needs its source Machine to still exist (`SOURCE_MACHINE_GONE`), because the new Machine is built from its settings (size, image, network). It gets a new MAC address, none of the source's port forwards, no data disks and no passthrough devices.
- There is no unattended restore: no schedule, no auto-start. Every start needs a person to confirm the hash.

## Preview

`POST /api/v1/restore/preview` (Write role), body:

```json
{ "source": { "kind": "backup", "name": "b1", "namespace": "default" },
  "target": { "name": "web-copy" },
  "options": { "start": false, "warn_age_days": 30 } }
```

Response: `will_create` (Machine and, for a snapshot, one claim per volume), `already_exists`, `machine` (vCPU, memory, disks, network, image), `blockers`, `warnings`, `ok`, `preview_hash`.

| Blockers | Meaning |
|---|---|
| `SOURCE_NOT_FOUND`, `SOURCE_NOT_READY` | no such backup or snapshot; a backup must be Complete (Succeeded), a snapshot ready |
| `IN_PLACE_ONLY`, `CROSS_NAMESPACE`, `SOURCE_MACHINE_GONE`, `BOOT_VOLUME_NOT_COVERED` | not restorable into a new Machine, see Rules |
| `TARGET_EXISTS`, `PVC_EXISTS`, `RESTORE_ACTIVE`, `INVALID_TARGET_NAME`, `NAMESPACE_MISSING` | name or namespace problems, or another restore into the same name is running |
| `QUOTA_EXCEEDED` | a ResourceQuota in the namespace (requests.cpu, requests.memory) would be exceeded |
| `NO_CAPACITY` | no ready, schedulable node has the memory (and CPU) when the Machine is to be powered on. A backup copy lives on one node, so only that node counts. For a restore left powered off this is a warning |
| `STORAGE_CLASS_MISSING` | a snapshot volume's storage class no longer exists |

Warnings (do not block): `SOURCE_OLD` (older than `warn_age_days`, default 30), `CRASH_CONSISTENT`, `IMAGE_NOTE` (the source boots from an image; the restored disk replaces it), `NETWORK_RESET`, `DISKS_NOT_RESTORED`, `DEVICE_CLAIMS`, `CPU_OVERCOMMIT`, `STORAGE_CLASSES_UNKNOWN`, `NODES_UNKNOWN`, `BACKUP_NODE_UNKNOWN`.

The hash covers what the restore would do and what stops it (source status, Machine settings, items, blocker and warning codes). It does not cover free memory or the age in days, so it does not change on its own.

## Start

`POST /api/v1/restore/start` (Admin) with the same body plus `preview_hash`. The server previews again.

- no hash: `400 PREVIEW_HASH_REQUIRED`
- any blocker: `409 RESTORE_BLOCKED` with the fresh `preview`
- no blocker but a different hash: `409 PREVIEW_CHANGED` with the fresh `preview`
- otherwise `202` with the run

Nothing is created on a 409. A SOC audit event (`restore.start`: accepted or refused) is written either way.

## Progress, abort, notification

`GET /restore/runs` and `/restore/runs/:id` show status (`running`, `succeeded`, `failed`, `aborted`), the current phase and every phase with its start and end time. Phases come from what Kairon reports: for a snapshot `Restoring volumes`, then `Starting machine` if asked; for a backup `Waiting for the new Machine to halt`, `Restoring disks`, then `Starting machine`. A worker in veyron-api advances runs every `VEYRON_RESTORE_INTERVAL_SECS` (default 5; `0` turns it off). The run is a ConfigMap `veyron-restore-<id>` in the veyron-api namespace. Run one veyron-api replica.

`POST /restore/runs/:id/abort` (Admin) is **best effort**. It stops Veyron from going further, does not power the new Machine on, and deletes Kairon restore requests that have not finished. Kairon has no way to interrupt a disk copy that is already running on a node, so that copy may finish. The new Machine and restored volumes are left in place; delete them if you do not want them.

When a run ends, a SOC audit event is written (`restore.complete`, `restore.failed`, `restore.abort`) and a notification goes to the notification channels: a completed restore as `alert.resolved` (severity info), a failed or aborted one as `alert.triggered` (critical or warning), source `restore`. A channel that only takes warnings and above will not get the completion.

## CLI

```bash
veyron --namespace veyron-system restore-preview --backup b1 --target web-copy
veyron --namespace veyron-system restore-start   --backup b1 --target web-copy --preview-hash <hash>
veyron --namespace veyron-system restore-status [<id>]
veyron --namespace veyron-system restore-abort <id>
```

`--namespace` is where veyron-api runs (the records live there); the backup's namespace is `--source-namespace` (default `default`). Use `--snapshot NAME` for a disk snapshot, `--start` to power the new Machine on. A refused start prints the fresh preview and exits non-zero.

## Console

Storage and network > Guided restore: choose a source (only Complete backups and ready disk snapshots are offered), name the new machine, read the preview (blockers and warnings highlighted), confirm the hash, follow the phases. If the start is refused the wizard shows the new preview.
