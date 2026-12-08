<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Troubleshooting

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Start with **Operations → Health** in the console. It names most problems and offers a fix or the command to run
([what it checks](operations.md#health)).

## Known issues

| Issue | What to expect |
|---|---|
| **Agent sandboxes do not start on a default install** | On the default Firecracker backend there is no guest kernel on the node and the default template does not boot that way; a fix is in progress. The Sandboxes page shows why one failed ([details and possible workarounds](ai.md#agent-sandboxes)) |
| **Power actions take tens of seconds** | Start, stop, restart and pause are not instant. Wait for the status to change. One cause is fixed on Kairon `main` ([#439](https://github.com/zyvorai/zyvor-kairon/pull/439)), not re-tested on a host |
| **A slow create can be cancelled** | Fixed on `main` in FluxVM ([#1082](https://github.com/zyvorai/zyvor-fluxvm/pull/1082)) and Kairon ([#440](https://github.com/zyvorai/zyvor-kairon/pull/440)); not re-tested on a host |
| **Memory use is under-reported after a checkpoint restore** | Open |
| **Disk snapshots need CSI add-ons** | They are not present by default. Machines without them get [checkpoints](operations.md#snapshots-and-checkpoints) |
| **The container image is not publicly pullable** | `ghcr.io/zyvorai/veyron` needs pull credentials, so the installer's download step fails without them. Use [`--build-from-source`](install.md#if-the-image-download-fails) |

## Install

| Symptom | Fix |
|---|---|
| A preflight check fails | The installer says what is wrong and what to do; nothing has changed yet. Fix it and run the same command |
| `The Veyron image ... could not be downloaded` | See [If the image download fails](install.md#if-the-image-download-fails) |
| `could not compile` while building | Not enough memory. The build needs about 12 GB including swap |
| Anything else | `/var/log/veyron-install.log`, then `sudo bash scripts/install.sh --check`. Re-running is safe |

## Sign-in

| Symptom | Cause and fix |
|---|---|
| You do not have the password | [Read or reset it](install.md#your-first-sign-in) |
| `503 AUTH_NOT_CONFIGURED` on every request | `VEYRON_API_KEY` is not set on the API |
| `503 AUTH_NOT_CONFIGURED` on sign-in only | `VEYRON_JWT_ISSUER` is not set |
| `429 RATE_LIMITED` on sign-in | Too many attempts from this address; wait 5 minutes ([limits](api.md#limits-worth-knowing)) |

## Machines

| Symptom | What to check |
|---|---|
| Stays **Pending** with no host | No node has room, or none is labelled `kairon.zyvor.dev/capable=true`. The machine's **Events** tab says why |
| Stays **Pending** with a host | The node may still be downloading and preparing the boot image. Kairon reports no progress for that step |
| Stops in **Error** soon after create | The Kairon image cache is missing or not writable by UID 65532: `sudo chown -R 65532:65532 <cache dir>` |
| You cannot log in at the console | No SSH key was given and cloud images have no password. [Create it again with a key](getting-started.md#log-in-to-the-guest) |
| Cannot reach the machine over SSH or RDP | User-mode networking only exposes ports forwarded at creation. The **Network** tab shows them |
| The guest cannot reach the network | Check **Network access** for its [egress policy](kairon-ops.md#network-access-per-vm-egress) |
| "Control socket missing" | FluxVM cannot control the running machine. Power-cycle it (the guest gets no clean shutdown). Set `RuntimeDirectoryPreserve=yes` in `fluxvm.service` |
| Restart failed and the machine is off | Read the reason shown, then press **Start** |
| Checkpoint shows `Unconfirmed` | The node did not confirm the save. It becomes `Ready` if the node later lists it; do not assume it exists |
| Checkpoint restore refused (`409`) | Start the machine first |
| Snapshot refused (`409` or `501`) | The reply gives the reason and the fix ([mechanisms](kairon-ops.md#snapshots-and-restore-on-kairon)) |

## Console, logs and guest commands

These go through the kairon-node relay. If they all fail:

1. Check that the `veyron-kairon` Secret holds `VEYRON_KAIRON_NODE_URL` and `KAIRON_NODE_CONSOLE_TOKEN`
   ([Kairon settings](deploy.md#kairon-settings)). Health offers **Link the console** when it can do this for you.
2. Keep `{node_ip}` literal in the URL. A fixed address makes machines on other nodes answer "VM not found".
3. With the Helm chart, allow egress to the relay: the default NetworkPolicy blocks it ([Helm](deploy.md#2-helm)).
4. A `readonly` account cannot open VNC or serial.

## Collect information

```bash
kubectl -n veyron-system get pods
kubectl -n veyron-system logs deploy/veyron-api --tail=200
kubectl get machines -A
kubectl -n <namespace> describe machine <name>
veyron preflight      # checks the configuration the API reads
veyron doctor         # checks the cluster connection
```

Every API response has an `X-Request-Id`; quote it when you report a problem. Report security issues as described in
[SECURITY.md](../SECURITY.md).

More specific tables: [SSO](sso.md#common-problems) · [GPU](gpu.md#troubleshooting) ·
[two sites](multi-site.md#troubleshooting) · [Setura](setura.md#check-and-remove)
