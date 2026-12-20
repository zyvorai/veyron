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
| **The installer cannot download the image** | `ghcr.io/zyvorai/veyron` is public, so this means no route to ghcr.io (proxy, firewall, air gap) or a mirror you pointed `--image` at. Fix the route, or use [`--build-from-source`](install.md#if-the-image-download-fails) |

## Install

| Symptom | Fix |
|---|---|
| A preflight check fails | The installer says what is wrong and what to do; nothing has changed yet. Fix it and run the same command |
| `The Veyron image ... could not be downloaded` | See [If the image download fails](install.md#if-the-image-download-fails) |
| Pod in `ErrImagePull` or `ImagePullBackOff` (Helm or manifests) | The image is public, so check the node can reach `ghcr.io` and that `image.tag` exists (`0.8.0`, not `v0.7.0`). If you set `image.repository` to a private mirror, create a pull Secret and name it in `imagePullSecrets`. Or run the [release binary](install.md#path-1-release-binary), which needs no image |
| `could not compile` while building | Not enough memory. The build needs about 12 GB including swap and takes about 45-60 minutes ([install.md](install.md#which-path-should-i-pick)) |
| Anything else | `/var/log/veyron-install.log`, then `sudo bash scripts/install.sh --check`. Re-running is safe |

## Sign-in

| Symptom | Cause and fix |
|---|---|
| You do not have the password | [Read or reset it](install.md#your-first-sign-in) |
| `503 AUTH_NOT_CONFIGURED` on every request | `VEYRON_API_KEY` is not set on the API. With the release binary, load your env file before starting it (`set -a; . ./api.env; set +a`; [install.md](install.md#path-1-release-binary)) |
| `GET /healthz` answers `401` | It is not an anonymous probe: it needs a key like the rest of the API. Use `GET /api/v1/health` with `Authorization: Bearer <key>` or `X-API-Key: <key>` |
| The browser warns the connection is not private | Veyron's own certificate is self-signed; expected on a new install. Accept it once, or [use your own certificate](install.md#the-https-certificate). `curl` needs `-k` for the same reason |
| Console sign-in is refused but the API key works | Console sign-in needs `VEYRON_JWT_ISSUER` (and normally `VEYRON_JWT_SECRET`) set; the `admin` password is `VEYRON_BOOTSTRAP_ADMIN_PASSWORD`, else the API key |
| `503 AUTH_NOT_CONFIGURED` on sign-in only | `VEYRON_JWT_ISSUER` is not set |
| Every user who signs in with your provider is read-only | The ID token has no group claim: Veyron asks for `openid profile email` only. Emit a role claim at the provider and set `VEYRON_OIDC_ROLE_CLAIM`, or set `VEYRON_OIDC_SCOPES` ([identity.md, roles](identity.md#signing-in-with-haven)) |
| The provider answers `invalid_client` at sign-in | The client secret does not match. A newline at the end of the secret file is trimmed from this version on; with an older build, remove it (`tr -d '\n'`) |
| `kube_client::client Unsuccessful data error parse: 404 page not found` in the log (older builds), repeatedly after a sign-in | Not an error in Veyron. The Kubernetes API server answers a path it does not serve (an optional CRD such as Argo CD, Flux, Velero, Cilium or Gateway API that is not installed, or no metrics server) with plain text instead of a `Status` object, and the kube client logs that at WARN. Veyron treats the feature as absent and carries on; nothing is missing from the `veyron-sessions` ConfigMap (a missing ConfigMap gives a normal JSON 404, and the sessions store creates it). This version hides that one line; to see it again set `RUST_LOG=info,kube_client=warn` |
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
5. Installed with Helm? The chart does not load the `veyron-kairon` Secret (set `integrations.existingSecret`), and its
   default NetworkPolicy blocks port 8090 ([how Veyron connects to Kairon](install.md#how-veyron-connects-to-kairon)).

## AI assistant

| Symptom | Fix |
|---|---|
| The assistant is off after you set a model URL, and the log names the URL | The SSRF screen refuses `localhost`, `127.` and `169.254.` addresses and `metadata.` hosts, so a port-forwarded local model URL is blocked. Use a cluster or LAN address ([ai.md](ai.md#choosing-the-model)) |
| With Helm, the model is unreachable | The default NetworkPolicy blocks it; add a policy or set `networkPolicy.enabled=false` |
| Tool calls never happen | The model must support tool calling |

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
