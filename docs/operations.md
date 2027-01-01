<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Everyday operations

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

What you do with a machine after it exists: console, power, resize, clone, delete, snapshots, network access, and the
pages that tell you whether things are healthy. Routes are under `/api/v1`; roles are `readonly`, `write` and `admin`
([api.md](api.md#roles)).

**Tested live** on a single node (k3s, Ubuntu 26.04, KVM): create, VNC console, restart, pause and unpause, clone,
delete, checkpoint save, the Network access page, compliance and security findings, the audit trail, health checks and
the GitOps preview. Everything else here is described from the code and its automated tests.

## Open a machine and its console

**Compute → Machines → Open** goes to the machine's own page, with the tabs **Info**, **Events**, **Logs**, **Guest**,
**Network**, **Protection**, **YAML** and **Ops**. A machine that is failed or pending opens on **Events**.

**Logs** shows what the guest printed on its serial console, where a boot that never finishes or a failed
cloud-init says why. Pick how many lines to read, filter them, refresh or download. It needs a `write` or `admin`
account and the [node relay](deploy.md#kairon-settings).

**Overview → Consoles** (or the console action on a machine) opens VNC in the browser. VNC and serial need a `write` or
`admin` account and the [node relay](deploy.md#kairon-settings). Veyron sets no guest password: see
[Log in to the guest](getting-started.md#log-in-to-the-guest).

## Start, stop, restart, pause

| Action | Route (`write`) | Notes |
|---|---|---|
| Start | `POST /vms/:ns/:name/start` | Boots the same disk |
| Stop | `POST /vms/:ns/:name/stop` | Powers off (`Halted`) and keeps the disk |
| Restart | `POST /vms/:ns/:name/restart` | Power off, wait, power on: Kairon has no restart verb |
| Pause, unpause | `POST /vms/:ns/:name/pause`, `unpause` | Suspends and resumes the guest |

**Power actions take tens of seconds.** Wait for the status to change before acting again.

A restart does not depend on your browser or request staying open:

- It waits up to 5 minutes for the guest to power off.
- If it is still running when the API answers, the reply is `202` with `in_progress: true`. The console shows
  **Restarting…** until it ends, or a failure with the reason and a **Start** button. `GET /vms` carries the same in
  `power_operation`.
- A **Stop** sent during a restart wins. A second restart joins the first.
- If `veyron-api` restarts mid-way, the machine stays off until it is back. The new process finishes an operation younger
  than 15 minutes; an older one is marked failed and the machine is left off.

The same applies to a [resize that restarts](#resize). Durable, idempotent start and stop requests with history are a
separate feature: [enterprise-workflows.md](enterprise-workflows.md).

## Resize

`GET /vms/:ns/:name/resize` shows the current size and hot-add ceilings. `POST` it with `{cpus?, memory?, mode?}`:

| `mode` | Behaviour |
|---|---|
| `auto` (default) | Never restarts a running machine: hot-adds, or refuses with `409` |
| `hot` | Hot-plug: grow only, within the Machine's `maxCpu` / `maxMemory` |
| `cold` | Stops the machine, changes its size and starts it again. A refused resize starts it at the old size |

## Clone and delete

- **Clone:** `POST /vms/:ns/:name/clone` with `{"new_name": "..."}`. A machine that uses PersistentVolumeClaims cannot be
  cloned; snapshot it and restore into a new claim.
- **Delete:** `DELETE /vms/:ns/:name`. The console asks you to confirm. There is no undo.

## Snapshots and checkpoints

Veyron picks the mechanism for each machine ([details](kairon-ops.md#snapshots-and-restore-on-kairon)):

| Kind | Used when | Restore |
|---|---|---|
| **Checkpoint** (memory and disk, held on the node) | A Running or Paused QEMU or Cloud Hypervisor machine without usable CSI snapshots | In place |
| **Disk snapshot** (CSI) | The machine has a PVC-backed volume and the cluster has the CSI snapshot add-ons | Into a new machine |

**Disk snapshots need CSI add-ons that a default install does not have**: the VolumeSnapshot CRDs, the
snapshot-controller, a snapshot-capable CSI driver and a VolumeSnapshotClass. The console shows the commands; Veyron
installs nothing. Snapshot schedules only take disk snapshots.

Take one from the machine's **Protection** tab, or:

```bash
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/snapshots/default/demo/create" -d '{"name":"before-upgrade"}'
```

Saving a checkpoint can take minutes with the guest frozen. The request returns while it is still running; follow the
list until the status leaves `Saving`. `Unconfirmed` means the node stopped answering before it finished.

**Restoring** a checkpoint (`POST /snapshots/:ns/:name/restore`, `admin`) rewinds the machine in place. It is refused
while the machine is meant to be off. Checkpoint restore has not been tested live.

## Network access

**Storage and network → Network access** shows what each machine may reach and applies presets, learn mode and timed
changes. It governs guests on user-mode networking. Changing a policy needs `admin`
([routes and rules](kairon-ops.md#network-access-per-vm-egress)).

## Findings, compliance and audit

- **Security → Security findings** and **Compliance** judge each Kairon `Machine` with the same rules and severities:
  resource limits; vTPM (only on QEMU and Cloud Hypervisor); Secure Boot (only on QEMU); open outbound policy (user-mode
  guests); anti-spoofing (bridged guests). Compliance also has cluster-wide controls such as NetworkPolicy and
  RoleBinding. A control that cannot apply is reported as not applicable. If the machines cannot be listed, you get an
  error rather than a clean score. Routes: `GET /security/findings`, `GET /security/posture`, `GET /compliance/status`.
  CVEs appear only when a [vulnerability scanner](integrations.md#vulnerability-scanning) is configured and answers;
  the page says when it did not.
- **Security → Audit log** (`GET /audit/trail`) lists changes made through Veyron and who made them. Changes made with
  `kubectl` are not recorded. The log is a bounded buffer; ship it to a SIEM to keep it ([soc.md](soc.md)).

## Health

**Operations → Health** (`GET /health/checks`) runs plain-language checks: the Kairon controller and node agent, KVM,
the image cache, disk space, the backup destination, the certificate, crashing pods, snapshots and the console link.
Some checks offer a fix (`admin`); host problems show the command for you to run. See
[troubleshooting.md](troubleshooting.md).

## GitOps preview

**Platform → GitOps and catalog → Machines as manifests** previews or downloads a namespace's Machines as a Kustomize tree
(`GET /gitops/export?namespace=`, `write`, because cloud-init can hold credentials). Status, UIDs, resource versions and
node placement are removed; **Keep node pinning** keeps the placement.

## Upgrade

Use the same route you installed with. This page adds no steps of its own.

- **Veyron, remote script:** run `./scripts/deploy-remote.sh <host> <user>` again. A redeploy keeps the existing
  credentials Secret ([getting-started.md](getting-started.md#default-credentials)).
- **Veyron, Helm:** `helm upgrade --install veyron ./charts/veyron -n veyron-system ...`, as in
  [deploy.md](deploy.md#2-helm) and the image example under [Container image](deploy.md#container-image). When upgrading,
  pass the same values files again or add `--reset-then-reuse-values` (Helm 3.14+), or your earlier settings are dropped.
- **Veyron, binary:** install the new [release binary](deploy.md#release-binaries).
- **Kairon:** `kaironctl upgrade --check` compares the installed chart with the latest release and changes nothing.
  `kaironctl upgrade` upgrades the Helm release in `kairon-system`; add `--dry-run` first. `kaironctl history` lists
  revisions and `kaironctl rollback [REVISION]` goes back to one. A rollback restores the chart and values of that
  revision; it does not downgrade CRD versions already applied.
- **Installed with the one-command installer:** it does not upgrade existing Helm releases when run again
  ([install.md](install.md#safe-to-run-again)); upgrade Veyron and Kairon with the Helm and `kaironctl` routes above.

## Uninstall

- **One-command installer:** `--uninstall` removes Veyron and Kairon (and FluxVM and the cluster if the installer put them
  there). It needs `--yes` or a typed confirmation, and keeps machine disks ([install.md](install.md#options)).
- **Veyron, remote script install:** delete your VMs first, then follow [Uninstall](uninstall.md).
- **Veyron, Helm:** `helm uninstall veyron -n veyron-system`; the image-store PVC is kept ([deploy.md](deploy.md)).
- **Kairon:** `kaironctl uninstall`. It refuses while Machine objects exist unless you pass `--force`; `--dry-run`
  shows what it would do.

## See also

[getting-started.md](getting-started.md) · [troubleshooting.md](troubleshooting.md) · [reference.md](reference.md)
