# Patch Center and upgrade pre-check

The Patch Center shows which Machines can be patched, reads what is pending inside Linux guests, and writes a patch **plan**: waves, a rollback snapshot first, and a plan hash. The upgrade pre-check runs read-only checks before you upgrade k3s, Kairon or Veyron and gives a go / no-go answer.

**Veyron does not apply patches.** `POST /patch-center/apply` answers 501. Both features are read-only against the cluster and the guests. Everything below is **Not verified on hardware**: the logic is tested with fixtures, and the in-guest read has not been run against a live guest.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Inventory with a capability gate per Machine and the reason it is gated | built | unit tests; role matrix test through the real router |
| Read of a guest's pending updates (apt, dnf, yum, zypper), stored in a ConfigMap | built | script and parser unit tests; **not run on a live guest** |
| Per-Machine and fleet plan: waves, rollback snapshot first, maintenance-window hint, plan hash | built, plan-only | unit tests on fixtures |
| Upgrade pre-check (k3s, Kairon, Veyron) | built, read-only | unit tests on fixtures; **not run on a multi-node cluster** |
| Applying a plan (waves, health gates, timeouts, reboots) | **not built** | `POST /patch-center/apply` answers 501 |
| Windows guests | **not built** | gated: Veyron does not read Windows Update state |
| Enforcing or scheduling the maintenance window | **not built** | the window is a hint carried in the plan and its hash |
| k3s datastore (etcd or SQLite) snapshots in the pre-check | **not built** | the check is always Unknown |

### Why apply is not built

One primitive exists: `POST /api/v1/vms/{ns}/{name}/guest/patch` runs a one-shot package upgrade in one guest. It has no waves, no health gate, no per-machine timeout beyond the relay's, and no reboot handling. Wrapping it in a fleet apply would look safer than it is, so the Patch Center does not. It stays a per-machine action you call yourself.

## Inventory

`GET /patch-center/status[?namespace=ns]` (ReadOnly), `veyron patch-status`, Operations > Patch Center.

Per Machine:

- **Gate.** A Machine is patchable (`capable`) only when it is Running, its guest agent is enabled (`spec.guestAgent.enabled`), FluxVM has not lost control of it, it is not a Windows guest (recognised from the image name), and, once read, the guest has a supported package manager. Otherwise `gated_by` lists every reason.
- **Patch state.** `unknown` until the guest has been read; then `current`, `updates` or `security` with the numbers, the package manager and how many hours ago it was read. A guest that was never read is never shown as up to date.
- **Rollback.** `disk`, `checkpoint` or `none`, from the same snapshot-capability logic as the snapshot pages.

### Reading a guest

`POST /patch-center/machines/:ns/:name/check` (Write), `veyron patch-check ns/name`, "Read guest" in the console. It runs a read-only script through the guest-exec relay:

- apt: `apt-get -s upgrade` against the package lists already on the guest. It never runs `apt-get update`, so the counts are only as fresh as the lists; the index age is reported and plans warn when it is a day old or more.
- dnf, yum: `check-update` and `updateinfo list security`. zypper: `lu`. These may refresh the package manager's own metadata cache. zypper cannot report a security count or whether a reboot is needed, so those stay unknown.
- A guest that answers in an unexpected shape, or a relay that refuses the command (for example the agent policy disables shell exec), is an error and the stored state is left as it was. Nothing is guessed.

The result is kept in the ConfigMap `veyron-patch-state` in the namespace veyron-api runs in (one key per Machine, `<namespace>.<name>`), so a restart loses nothing. The 50 newest package names are kept per Machine.

## Plan

`POST /patch-center/plan` (Write) for the fleet, `POST /patch-center/machines/:ns/:name/plan` (Write) for one Machine, `veyron patch-plan`.

Request (all optional; unknown fields are refused):

```json
{
  "namespace": "prod",
  "machines": ["prod/web-1", "prod/db-1"],
  "security_only": true,
  "max_concurrency": 2,
  "window": {"days": ["sat", "sun"], "start": "02:00", "duration_minutes": 120, "timezone": "UTC"},
  "allow_without_snapshot": false
}
```

The plan is computed from what Veyron knows now; it does not read any guest. It contains:

- **Waves** of at most `max_concurrency` Machines, spread over nodes where possible. Wave N+1 starts only when every Machine of wave N is Running, answers on its guest agent and shows no pending updates in a new check.
- Per Machine four steps, none executed (`executed: false`): take the rollback snapshot, apply the updates (all, or security only), reboot if required, verify.
- **Left out**, with a code and a reason: `gated`, `unread` (run a check first, so the plan does not guess), `current`, `no_security`, `security_unknown`, `no_snapshot` (no rollback point can be taken; `allow_without_snapshot` plans it with a warning), `not_found`.
- A `window` hint, echoed and included in the hash. Veyron does not schedule or enforce it.
- `plan_hash`: SHA-256 over the options, the waves (Machine UID, counts, reboot flag, rollback mechanism) and what was left out. It does not change with the clock. If a guest is read again and its numbers change, the hash changes.
- `plan_only: true`, `executable: false`, and the apply status.

### Apply

`POST /patch-center/apply` is Admin and answers **501** with `implemented: false`. Callers cannot enable it with a body or a flag.

## Upgrade pre-check

`GET /upgrade-check?component=k3s|kairon|veyron[&target=VERSION][&backup_max_age_hours=24]` (ReadOnly), `veyron upgrade-check`, the "Upgrade pre-check" tab.

Each check is `pass`, `fail` or `unknown`, with a reason and the numbers behind it. A check that could not read what it needs is `unknown`, never `pass`.

| Check | Applies to | Fails when |
|---|---|---|
| `nodes_ready` | all | any node is not Ready (cordoned nodes are reported) |
| `version_skew` | all | k3s: nodes more than one minor release apart, a target that is a downgrade or skips a minor release. Kairon: controller and node agent on different versions, downgrade, major change. Veyron: downgrade, major change. Versions that are not semver (a digest, a branch tag) are `unknown` |
| `drain_capacity` | k3s | losing any one node would strand a running Machine (reuses failover headroom: CPU, memory, selectors, taints, local volumes). On one node it says the upgrade is an outage |
| `disruption_budgets` | k3s | a PodDisruptionBudget or MachineDisruptionBudget with matching workloads allows zero disruptions |
| `backups_recent` | all | a running Machine has no successful `MachineBackup` younger than `backup_max_age_hours` (default 24). Snapshots do not count |
| `datastore_backup` | k3s | never: always `unknown`; Veyron cannot see k3s etcd or SQLite snapshots |
| `crd_versions` | all | a Kairon (`kairon.zyvor.dev`) or Veyron (`veyron.io`) CRD stores objects in a version that is no longer served |
| `pending_migrations` | all | a `MachineMigration` is still in flight; `unknown` when a CRD holds more than one stored version (storage migration) |

Checks that do not apply (a Kairon or Veyron upgrade does not drain nodes) are listed under `skipped` with the reason.

**Verdict:** `no-go` when any check fails; `incomplete` ("not a go yet") when none fails but some are unknown; `go` only when every check passed. A k3s check is therefore never a plain `go`, because the datastore backup can only be confirmed by a person. The checks are not a guarantee.

## Roles and RBAC

| Route | Role |
|---|---|
| `GET /patch-center/status`, `GET /upgrade-check` | ReadOnly |
| `POST /patch-center/machines/:ns/:name/check`, `POST /patch-center/plan`, `POST /patch-center/machines/:ns/:name/plan` | Write |
| `POST /patch-center/apply` | Admin (answers 501) |

Mutating routes are audited by the global SOC audit middleware like every other mutating route; this includes a refused apply.

New Kubernetes permission: `get`, `list` on `policy/poddisruptionbudgets` (cluster-wide), added to `deploy/k8s.yaml`, `charts/veyron/templates/clusterrole.yaml` and `scripts/deploy-k8s-remote.sh`. Without it the `disruption_budgets` check reports `unknown`. The state ConfigMap uses the ConfigMap access Veyron already has in its own namespace.

## CLI

```
veyron --namespace veyron-system patch-status --machine-namespace prod
veyron --namespace veyron-system patch-check prod/web-1
veyron --namespace veyron-system patch-plan --machine-namespace prod --security-only --max-concurrency 2 --window 'sat,sun 02:00 120 UTC'
veyron --namespace veyron-system upgrade-check --component k3s --target v1.32.1+k3s1
```

`--namespace` is the namespace veyron-api runs in (it holds the stored guest reads).
