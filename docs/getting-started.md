<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Getting started: your first machine

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

From a Kubernetes cluster to a running VM you can log in to. Starting from a bare server instead? Use the
[one-command installer](install.md), then come back at [Create a VM](#4-create-a-vm).

**Tested live:** creating a machine and its VNC console, on a single node (k3s, Ubuntu 26.04, KVM). Multi-node setups
have not been tested live.

## What you need

- A Kubernetes cluster (k3s works well) whose VM hosts are Linux with `/dev/kvm`.
- [Kairon](https://github.com/zyvorai/kairon) installed in `kairon-system`, with FluxVM on each VM host
  and an image cache on each node (`KAIRON_IMAGE_CACHE_DIR`, Helm `node.imageCacheDir`). Template
  disks and imported VMs download into it; without it they stop in `Error`.
- `kubectl` and `helm` on your workstation, and SSH access to one cluster node for the remote
  deploy script.
- For the remote deploy script, which compiles the images on the node: about 12 GB of RAM plus swap
  and about an hour on 4 vCPUs. A 6 GB node without swap ran out of memory in the Rust build.

Check a host before you start:

```bash
./scripts/cluster/preflight-node.sh <host> <user>     # /dev/kvm, virt-host-validate, swap
```

## 1. Install Kairon

First create the image cache on each VM host. `kairon-node` runs as UID 65532 and Kubernetes `fsGroup`
does not apply to hostPath volumes, so it must own the directory:

```bash
sudo install -d -o 65532 -g 65532 /var/lib/fluxvm/images/cache      # on each VM host
```

For the browser console, `kairon-node` must also reach each VM's console socket. On each VM host, give UID 65532 access
to FluxVM's instance directory and make new sockets group-writable (this restarts FluxVM; the one-command installer does
the same):

```bash
sudo setfacl -m u:65532:rwx /var/lib/fluxvm/instances && sudo setfacl -d -m u:65532:rwx /var/lib/fluxvm/instances
sudo install -d /etc/systemd/system/fluxvm.service.d
printf '[Service]\nUMask=0002\n' | sudo tee /etc/systemd/system/fluxvm.service.d/console-acl.conf
sudo systemctl daemon-reload && sudo systemctl restart fluxvm
```

Then install, with the dashboard and the console relay on:

```bash
kubectl label node <vm-host> kairon.zyvor.dev/capable=true
helm upgrade --install kairon oci://ghcr.io/zyvorai/charts/kairon \
  -n kairon-system --create-namespace \
  --set node.imageCacheDir=/var/lib/fluxvm/images/cache \
  --set ui.enabled=true --set console.enabled=true \
  --set console.vmSocketDir=/var/lib/fluxvm/instances
```

Leave out the last two `--set` lines (and the host step) if you do not need the browser console. Everything else works, and
Veyron's Health page then reports the console link as not working. Machines created before the host step need a restart
before their screen opens.

## 2. Deploy Veyron

The remote script syncs the source to a node, builds the images there and applies the manifests in
`veyron-system`:

```bash
./scripts/deploy-remote.sh <host> <user>
```

Or use the Helm chart in [`charts/veyron`](../charts/veyron) (see [deploy.md](deploy.md#2-helm)). The
`ghcr.io/zyvorai/veyron` image cannot be pulled anonymously, so the cluster needs pull credentials (`imagePullSecrets`,
see [Container image](deploy.md#container-image)), or build from source with the script above. The
[release binaries](deploy.md#release-binaries) or a source build run the API and console outside the cluster.

For the browser console, guest commands and VM-state snapshots, Veyron talks to each node's
kairon-node relay. Give it the address template and token in an optional Secret. Keep `{node_ip}`
literal: Veyron replaces it per VM with that VM's node address, which matters as soon as you have
more than one node:

```bash
kubectl -n veyron-system create secret generic veyron-kairon \
  --from-literal=VEYRON_KAIRON_NODE_URL='https://{node_ip}:8090' \
  --from-literal=VEYRON_KAIRON_NODE_TLS_INSECURE=1 \
  --from-literal=KAIRON_NODE_CONSOLE_TOKEN=<kairon-node console token>
kubectl -n veyron-system rollout restart deploy/veyron-api
```

Kairon's console relay serves HTTPS with its own certificate, hence `https` and `TLS_INSECURE` (fine for a lab; set
`console.tls` in the Kairon chart to use your own CA). Without them the console answers "Client sent an HTTP request to an HTTPS
server". `deploy/k8s.yaml` and the remote script load this Secret when it exists. The Helm chart does not: put the same
variables in a Secret and name it in `integrations.existingSecret` ([deploy.md](deploy.md#2-helm)).

## 3. Sign in

Open `https://<node-ip>:30151/console`. The certificate is self-signed on first deploy.

![Sign in](assets/console-login.png)

### Default credentials

| Field    | Value |
|----------|-------|
| Username | `admin` |
| Password | random on a first install |
| API key  | random on a first install |

Read them with the default namespace and Secret name (use yours if you changed them):

```bash
# console password
kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo
# API key
kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.api-key}' | base64 -d; echo
```

The sign-in page shows the first command under **Don't have a password?**. The deploy scripts also save both to
`~/.config/veyron/hosts/<host>.env` on the machine that ran them. A packaged binary install writes them to the product
env file.

The deploy scripts and the Helm chart generate them unless you set your own:

- **Console password:** `VEYRON_BOOTSTRAP_ADMIN_PASSWORD` (Helm: `auth.adminPassword`), stored as
  `admin-password` in the `veyron-api-key` Secret.
- **API key:** `VEYRON_API_KEY` (Helm: `auth.apiKey`), stored as `api-key` in the same Secret.
- **Lab opt-in:** `VEYRON_LAB_DEFAULTS=1` (deploy scripts), `auth.labDefaultCredentials=true` (Helm) or
  `PKG_LAB_DEFAULTS=1` (packaged install) use the well-known `Admin@321` for a first install. Anyone who can reach the
  console can guess it.
- **Existing installs keep their values.** One that already uses `Admin@321` still does until you change it.
- `helm template` and Argo CD cannot read the stored Secret, so set `auth.apiKey` and `auth.adminPassword` there.
- A redeploy keeps whatever the existing Secret holds, so a rotated key survives upgrades.
- Console sign-in needs `VEYRON_JWT_ISSUER`; without it `POST /api/v1/auth/login` answers `503 AUTH_NOT_CONFIGURED`.
  The signing secret is `VEYRON_JWT_SECRET` (the deploy paths set a random one). When it is unset, Veyron generates one
  and keeps it in the Secret `veyron-session-key`.
- If `VEYRON_BOOTSTRAP_ADMIN_PASSWORD` is unset, the bootstrap `admin` password is the value of `VEYRON_API_KEY`; with
  neither set no account is created. The account is only created when it does not exist yet; set
  `VEYRON_BOOTSTRAP_ADMIN_SYNC=1` to overwrite its password from the environment on every start,
  `VEYRON_BOOTSTRAP_ADMIN_USER` to name the account something other than `admin`, or `VEYRON_BOOTSTRAP_ADMIN=0` to skip
  the bootstrap. The Helm chart sets sync to `1`.

On a brand-new install a setup wizard opens first. The login screen shows the host you are connecting to ("Connecting to `<host>`"), so you can check
you are on the right cluster before signing in.

Production setups add
role-scoped keys and SSO ([api.md](api.md), [sso.md](sso.md)). Local accounts and their roles are managed under
**Security → Users and roles** (admin only); deleting an account or resetting its password also ends its signed-in sessions.

## 4. Create a VM

In the console choose **Create a machine** (also under ⌘K):

1. **Operating system.** Pick a template. With images in your catalog you can also **Boot from** a catalog image or
   install from an ISO.
2. **Size.** Sizes larger than any host are disabled. Sizes that do not fit the room left right now are marked: the
   machine may stay Pending. This is advice; the API checks tenant quota, not host capacity.
3. **Name.** Linux guests that get cloud-init take the machine name as their hostname.
4. **How will you log in?** Paste an SSH public key (see below).

A new machine can show **Pending** for a few minutes while its node downloads and prepares the boot image. The page says
whether a host has been assigned; Kairon reports no progress for the image step.

### Log in to the guest

**Veyron sets no password on a guest.** Cloud images have none, so without an SSH key nobody can get past the login
prompt, on the VNC console either. The create form keeps **Create** disabled until you add a key or tick that you
understand no one will be able to log in (or, for a catalog image, that the image has its own account). ISO installs and
Windows need no tick: the account comes from the installer or the image.

That check is only in the console form. The API, the CLI, AI plans and the Templates page can still create a machine
with no way in.

With a key, `ssh` as the image's default user (for example `ubuntu`). On user-mode networking the create response
carries `ssh_port`, a port forwarded on the machine's node: `ssh -p <ssh_port> ubuntu@<node-ip>`.

### Open the console

Open the machine and start the console for an in-browser VNC session. VNC and serial need a `write` or `admin` account.

### The same through the API

```bash
export VEYRON_API_KEY="$(kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.api-key}' | base64 -d)"
curl -sk -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  -X POST https://<node-ip>:30151/api/v1/vms \
  -d '{"name":"demo","namespace":"default","template":"ubuntu-24.04","cpus":2,"memory":"4Gi",
       "cloud_init":"#cloud-config\nssh_authorized_keys:\n  - ssh-ed25519 AAAA... you@host\n"}'
```

To boot your own ISO or disk image, upload it first under **Images**; see
[windows.md](windows.md#installing-from-an-iso-on-kairon) and [api.md](api.md#images-on-kairon).

## 5. Check the deployment

Open **Operations → Health** in the console, or run the scripts from a checkout:

```bash
./scripts/verify-veyron-remote.sh <host>                          # API smoke test
VEYRON_API_KEY=<key> ./scripts/test-vm-daily-ops-remote.sh <host>  # VM lifecycle end to end (creates test VMs)
```

## See also

Next: [everyday operations](operations.md), [troubleshooting](troubleshooting.md), [architecture](architecture.md),
[production settings](deploy.md), [bringing existing VMs over](migrate.md).
