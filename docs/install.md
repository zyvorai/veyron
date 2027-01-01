<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Install Veyron

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Upgrade](upgrade.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Veyron is the console, API, multicluster view and AI assistant in front of [Kairon](https://github.com/zyvorai/zyvor-kairon)
(the VM controller) and, through Kairon, FluxVM (the VM runtime). Veyron keeps no database of its own: your VMs are
Kairon `Machine` objects in Kubernetes. So Veyron needs a Kubernetes cluster with Kairon installed, or it needs to
install them for you ([path 3](#path-3-one-command-on-a-bare-server)).

## Which path should I pick

| Path | Pick it when | You need | Registry login? | Tested |
|---|---|---|---|---|
| [1. Release binary](#path-1-release-binary) | You have a cluster with Kairon and want Veyron running in five minutes, on a laptop, a VM or a cluster node | A kubeconfig for that cluster; Kairon with `v1beta1` CRDs | No | Yes: clean-room run, Ubuntu 24.04 VM, k3s, Kairon 0.10.12, Veyron v0.7.0 |
| [2. In the cluster](#path-2-in-the-cluster-helm-or-manifests) | You want Veyron to run as a Deployment, kept running and upgraded by Kubernetes | A cluster with Kairon and Helm | No (public image) | Partly: clean-room run 2026-12-19 (Ubuntu 24.04 VM, k3s, Kairon 0.10.14, Helm 3.22, chart from tag v0.7.0, `image.tag=0.7.0`, no pull Secret): the image pulled anonymously in 20 s, the pod was 1/1, the console answered 200 on port 30151. The Kairon relay, VM creation and `integrations.existingSecret` were not exercised |
| [3. One command on a bare server](#path-3-one-command-on-a-bare-server) | A fresh Ubuntu or Debian server and you want k3s, FluxVM, Kairon and Veyron together | A server with virtualization on, 8 GB of memory (16 GB recommended) and 40 GB of disk | No (public image; `--build-from-source` is optional) | Installer logic only (fake `k3s`, `helm`, `curl`); never run for real |
| [macOS server](macos-server.md) | One Apple Silicon Mac | A Mac | n/a | See that page |

If you are unsure, start with path 1. It uses nothing private and does not change your cluster.

**Build time and memory, one number.** Anything that builds the Veyron image or binary from source takes about 45-60
minutes on 4 vCPUs and needs about 12 GB of RAM including swap (a 6 GB node without swap ran out of memory). This page
owns that number; other pages link here. A source build of the binary alone is described in
[Build from source](build.md).

## Path 1: release binary

Tested in a fresh Ubuntu 24.04 VM with k3s and Kairon 0.10.12: the steps below, with the variables set directly in the
shell, gave a console that answered HTTP 200, `GET /api/v1/health` 200 `healthy`, `GET /api/v1/vms` 200, the log line
`VM backend: kairon`, and an `admin` account created at start-up. Signing in from a browser, the multicluster view
and the AI assistant were **not** part of that run.

**1. Download and verify.** Nothing here needs a login.

```bash
V=v0.8.1; A=linux-amd64        # linux-arm64, darwin-amd64 or darwin-arm64
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/veyron-$A
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/SHA256SUMS
grep " veyron-$A\$" SHA256SUMS | (sha256sum -c - 2>/dev/null || shasum -a 256 -c -)   # expect "veyron-$A: OK"
chmod +x veyron-$A && sudo install -m 0755 veyron-$A /usr/local/bin/veyron
veyron --version
```

Signature check and the macOS Gatekeeper note: [deploy.md](deploy.md#release-binaries).

**2. Point it at the cluster.** Veyron reads a kubeconfig. On k3s the file is `/etc/rancher/k3s/k3s.yaml` and only root
can read it; the tested run was as root. As a normal user, copy it once:

```bash
mkdir -p ~/.kube && sudo cat /etc/rancher/k3s/k3s.yaml > ~/.kube/config && chmod 600 ~/.kube/config
export KUBECONFIG=~/.kube/config
```

The server address inside that file is `127.0.0.1`, so this works on the k3s node itself. From another machine, edit
the `server:` line to the node's address.

**3. Create the secrets file.** Keep secrets in a file only you can read, not on a command line (a command line shows
in `ps` and shell history). `VEYRON_API_KEY` is required: without it every request answers `503 AUTH_NOT_CONFIGURED`.
`VEYRON_JWT_SECRET` and `VEYRON_JWT_ISSUER` are needed for console sign-in.

```bash
umask 077; mkdir -p ~/.config/veyron
{
  printf 'VEYRON_API_KEY=%s\n' "$(openssl rand -hex 24)"
  printf 'VEYRON_JWT_SECRET=%s\n' "$(openssl rand -hex 32)"
  printf 'VEYRON_JWT_ISSUER=veyron\n'
  printf 'VEYRON_BOOTSTRAP_ADMIN_PASSWORD=%s\n' "$(openssl rand -hex 16)"
} > ~/.config/veyron/api.env
```

Leave `VEYRON_BOOTSTRAP_ADMIN_PASSWORD` out and the `admin` password is the API key instead. One variable per secret is
clearer: the API key is for programs, the password is for people.

**4. Make a certificate and start it.** A self-signed certificate is fine for a first try:

```bash
cd ~/.config/veyron
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=localhost -keyout tls.key -out tls.crt
set -a; . ./api.env; set +a
veyron api-serve --host 127.0.0.1 --port 5151 --tls --tls-cert tls.crt --tls-key tls.key
```

It runs in the foreground; stop it with Ctrl-C. Without `--tls` it serves plain HTTP, so keys cross the network in
clear text. To listen on other machines, use `--host 0.0.0.0` and a certificate that names the address. To keep it
running after you log out, run it from a systemd unit with `EnvironmentFile=` pointing at `api.env` (not verified).

**5. Check it.** In a second terminal. The header file keeps the key off the `curl` command line (`curl -H @file`
needs curl 7.55 or newer; not run for this page):

```bash
umask 077
( . ~/.config/veyron/api.env; printf 'Authorization: Bearer %s\n' "$VEYRON_API_KEY" ) > ~/.config/veyron/auth.hdr
curl -sk -H @$HOME/.config/veyron/auth.hdr https://127.0.0.1:5151/api/v1/health     # healthy
curl -sk -H @$HOME/.config/veyron/auth.hdr https://127.0.0.1:5151/api/v1/vms        # your VMs (empty on a new cluster)
```

`X-API-Key: <key>` works as well as `Authorization: Bearer <key>`. Note that `GET /healthz` (with a `z`) answers `401`
without a key: it is not an anonymous liveness probe. Use `/api/v1/health` with a key.

**6. Sign in.** Open `https://127.0.0.1:5151/console` (your browser warns about the self-signed certificate; that is
expected). User `admin`; the password is `VEYRON_BOOTSTRAP_ADMIN_PASSWORD` from `api.env` (open the file in an editor
rather than printing it). The account is created only if it does not exist yet. Browser sign-in was not part of the
tested run.

**What path 1 does not give you.** The console, guest commands, logs and snapshots talk to a relay on each Kairon node;
see [How Veyron connects to Kairon](#how-veyron-connects-to-kairon) for the two variables to add to `api.env`. The
image-store volume of the in-cluster install is also absent. Next: [create a VM](getting-started.md#4-create-a-vm).

## Path 2: in the cluster (Helm or manifests)

### Published versions

The newest release, 0.8.1, has release binaries, container images (`0.8.1`, `0.8.1-cloud`; `latest` and `latest-cloud`
point at the same builds; linux/amd64 and linux/arm64) and the Helm chart (`0.8.1`). 0.8.0 and older **do not include the
0.8.1 security fix** for unvalidated names in request URLs
([security advisories](https://github.com/zyvorai/veyron/security/advisories)), so upgrade from them.

**The container image is public.** `ghcr.io/zyvorai/veyron` can be pulled without logging in, so `helm install` needs no
pull Secret. Pin the tag: the chart's default `latest` moves with each release. If you mirror the image into a private registry of your own,
set `image.repository` and, for a registry that needs a login, `imagePullSecrets` (a standard `kubernetes.io/dockerconfigjson`
Secret; see the Kubernetes documentation). You can also skip the image and use [path 1](#path-1-release-binary).

### Install with Helm

The chart is in the repository (`charts/veyron`) and is also published as `oci://ghcr.io/zyvorai/charts/veyron`
(version `0.8.1`); the steps below use a checkout. The image tag defaults to the chart's version. Put the credentials in a values file instead of `--set` flags:

```bash
git clone https://github.com/zyvorai/veyron.git && cd veyron && git checkout v0.8.1
umask 077
{
  printf 'auth:\n  apiKey: "%s"\n  adminPassword: "%s"\n' "$(openssl rand -hex 24)" "$(openssl rand -hex 16)"
} > veyron-secrets.yaml
helm upgrade --install veyron ./charts/veyron -n veyron-system --create-namespace \
  --set image.tag=0.8.1 -f veyron-secrets.yaml
```

Helm stores the values you pass in its release record in the cluster, so treat `veyron-secrets.yaml` and that record as
secret. Leave `auth.*` empty and the chart generates random values and keeps them; read them back as in
[getting-started.md](getting-started.md#default-credentials). Open `https://<node-ip>:30151/console`.

Two things the chart does not do, both of which stop the console, logs and snapshots from working until you fix them:
it does not load the `veyron-kairon` Secret (set `integrations.existingSecret`), and its default NetworkPolicy blocks
the Kairon relay (port 8090) and any LLM endpoint. Details and the fix: [How Veyron connects to
Kairon](#how-veyron-connects-to-kairon) and [deploy.md](deploy.md#2-helm).

### Plain manifests

[deploy.md, section 3](deploy.md#3-plain-manifests). The same image-tag rule applies.

### Build the image yourself

```bash
./scripts/deploy-remote.sh <host> <user>        # builds on a cluster node and deploys; needs ../guestkit
```

About 45-60 minutes and 12 GB of memory including swap (see [above](#which-path-should-i-pick)). The image exists only
on that node (`imagePullPolicy: Never`). To use a registry instead, see [deploy.md](deploy.md#container-image).

## How Veyron connects to Kairon

- **Machines.** A VM in Veyron is a Kairon `Machine` custom resource. Veyron reads and writes them with the kubeconfig
  (path 1) or its service account (path 2). Kairon must serve the **`v1beta1`** CRDs; an older Kairon that serves only
  `v1alpha1` makes every VM call fail with "Resource not found". Kairon is installed first: [getting-started.md,
  step 1](getting-started.md#1-install-kairon). `veyron doctor` checks the kubeconfig, the cluster and the Machine CRD.
- **FluxVM.** Veyron never talks to FluxVM directly. Kairon's node agent (`kairon-node`) does, so FluxVM is reached only
  through Kairon.
- **With the Helm chart, one switch does this:** `--set kaironConsole.enabled=true` (after Kairon is installed with `console.enabled=true`). The rest of this item is what it does, for other installs.
- **The node relay.** **Kairon runs the relay only if it was installed with `console.enabled=true`** (off by default: without it `kairon-node` logs "VNC console relay disabled", nothing listens on 8090 and the Secret `kairon-console-token` does not exist). Turn it on with `kaironctl upgrade --reuse-values --set console.enabled=true --wait`. The browser console (VNC, serial), guest commands, `veyron logs` and VM-state snapshots go
  through `kairon-node`'s relay on port 8090 of the node a VM runs on. Veyron needs two settings:

  | Variable | Value |
  |---|---|
  | `VEYRON_KAIRON_NODE_URL` | `{node_ip}` written literally, for example `https://{node_ip}:8090`. Veyron replaces it per VM with that VM's node address; a fixed address makes VMs on other nodes answer "VM not found" |
  | `KAIRON_NODE_CONSOLE_TOKEN` | The relay token, kept by Kairon in the Secret `kairon-console-token` (key `token`) in `kairon-system` |
  | `VEYRON_KAIRON_NODE_TLS_INSECURE` | `1` while the relay uses its own self-signed certificate. The installer and the deploy scripts use `https` plus this; plain `http://{node_ip}:8090` is for a relay with TLS off |

  Read the token into a file without printing it, then put the three settings where Veyron reads its environment.
  For path 1, append to `api.env` and restart `veyron api-serve`:

  ```bash
  umask 077
  kubectl -n kairon-system get secret kairon-console-token -o jsonpath='{.data.token}' | base64 -d > relay-token
  {
    printf 'VEYRON_KAIRON_NODE_URL=https://{node_ip}:8090\nVEYRON_KAIRON_NODE_TLS_INSECURE=1\n'
    printf 'KAIRON_NODE_CONSOLE_TOKEN=%s\n' "$(cat relay-token)"
  } >> ~/.config/veyron/api.env
  rm relay-token
  ```

  For path 2 and the plain manifests, create the Secret `veyron-kairon` in `veyron-system` the same way, with
  `kubectl create secret generic veyron-kairon --from-file=KAIRON_NODE_CONSOLE_TOKEN=relay-token
  --from-literal=VEYRON_KAIRON_NODE_URL='https://{node_ip}:8090' --from-literal=VEYRON_KAIRON_NODE_TLS_INSECURE=1`,
  and restart the API. **The Helm chart does not load `veyron-kairon`**: pass the Secret name as
  `integrations.existingSecret`. **The chart's default NetworkPolicy blocks port 8090** (and any LLM endpoint, and
  Prometheus and similar): with it on, logs, snapshots and the console fail with HTTP 502 ("Connection refused" or
  "invalid international domain name"). Either set `networkPolicy.enabled=false`, or keep the policy and allow the node
  with `networkPolicy.extraEgress`. Use the node's **IPv4** address as a `/32` (an IPv6 address in an `ipBlock` makes
  Helm fail):

  ```yaml
  # netpol-values.yaml
  networkPolicy:
    extraEgress:
      - to:
          - ipBlock:
              cidr: 10.0.2.15/32      # kubectl get nodes -o wide: INTERNAL-IP (IPv4)
        ports:
          - protocol: TCP
            port: 8090
  ```

  ```bash
  helm upgrade veyron charts/veyron -n veyron-system --reuse-values -f netpol-values.yaml
  ```

  **The browser VNC console needs node setup on every Kairon node.** Install or upgrade Kairon with
  `--set console.vmSocketDir=/var/lib/fluxvm/instances`, give the relay user access to the VM sockets
  (`sudo setfacl -R -m u:65532:rwX,d:u:65532:rwX /var/lib/fluxvm/instances`), and make FluxVM create group-writable
  files (a drop-in `/etc/systemd/system/fluxvm.service.d/console-acl.conf` with `[Service]` and `UMask=0002`, then
  `systemctl daemon-reload && systemctl restart fluxvm`). Without it the console dialog stays black. The same steps are in
  [Kairon's getting started](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/getting-started.md). The **serial**
  console only works for a VM whose Machine has `spec.guestAgent.console` set; other VMs answer 502 there, which is
  expected, and the VNC console is the one to use.

  **Snapshots and backups are two different things.** `veyron snapshot-*`, `veyron backup-*` and the Snapshots page
  take checkpoints (memory and disk) through the relay. The Backups page and `GET /api/v1/backups` are S3 disk backups:
  they stay empty until Kairon runs with `node.cbtBackup.enabled=true` and the namespace has S3 credentials. A
  checkpoint that you made with `veyron backup-create` therefore appears under Snapshots, not Backups.

  Clean-room run 2026-12-19 (Kairon 0.10.14, Veyron 0.7.0 from the public image, Ubuntu 24.04 VM, k3s): with
  `integrations.existingSecret=veyron-kairon`, a VM created with `POST /api/v1/vms` (`{"name":..., "template":"debian-12"}`,
  a `template` alone works; `image` needs a published MachineImage) became a Kairon Machine and reached Running.
  Through the relay: logs (CLI and API, HTTP 200), snapshots created by the CLI and the API (Ready), a snapshot restored
  from the browser (the VM stopped, started from the snapshot and was Running again), and the **VNC console rendered the
  guest's login prompt in Chrome**. With the default NetworkPolicy the relay was blocked (HTTP 502) and the
  `extraEgress` rule above fixed it (HTTP 200). Not run: the serial console on a VM with the guest-agent console, S3
  backups, and `veyron snapshot-restore` from the CLI.
- **The image cache.** Every Kairon node needs an image cache directory writable by UID 65532, or VMs booted from
  templates stop in `Error` ([getting-started.md](getting-started.md#1-install-kairon)).

## Turn on the AI assistant (optional)

The assistant needs a chat endpoint; Veyron has no model of its own. Any OpenAI-compatible endpoint that supports
**tool calling** works. Set these on the API (in `api.env` for path 1; `ai.url`, `ai.apiKey`, `ai.model` in Helm, or
Settings in the console):

| Variable | Meaning |
|---|---|
| `VEYRON_AI_URL` | Base URL, for example `https://api.openai.com/v1` |
| `VEYRON_AI_API_KEY` | Bearer key (optional for a local server); keep it in the env file or a Secret, not on a command line |
| `VEYRON_AI_MODEL` | Model name |

More settings (rounds, timeout, rate limit) and the MCP server: [ai.md](ai.md). Points to know:

- Veyron refuses URLs that contain `localhost`, `169.254.` or `metadata.` and any `http://127.` address (an SSRF
  screen). **A model on your own machine reached through a port-forward such as `http://localhost:8000/v1` is
  refused**, and the refusal turns Veyron AI off. Use a cluster address (`http://nim.ai.svc:8000/v1`) or a public or
  LAN name.
- With the Helm chart's default NetworkPolicy the pod cannot reach the endpoint; allow it.
- Nothing the AI suggests changes anything by itself: every change is a **proposal** that a person with the right role
  approves ([safety model](ai.md#safety-model)).
- The AI features were not part of any live test.

## Uninstall

Delete the VMs you made first: they are Kairon `Machine`s and are **not** removed with Veyron. Then:

| You installed with | Remove |
|---|---|
| Path 1 | Stop `veyron api-serve`; `sudo rm /usr/local/bin/veyron`; `rm -r ~/.config/veyron` (this deletes `api.env`, the certificate and the header file). Veyron's own state stays in the cluster in the namespace it used (`VEYRON_NAMESPACE`, default `default`): list it with `kubectl -n <ns> get configmaps,secrets` and delete the `veyron-*` objects you do not want |
| Helm | `helm uninstall veyron -n veyron-system` (the image-store PVC is kept; delete it to drop uploads). Check the chart's state in `api.namespace` (default `default`) as above |
| `deploy-remote.sh` | [Uninstall](uninstall.md) |
| The installer | `sudo bash scripts/install.sh --uninstall`, see [Options](#options) |

Kairon and FluxVM stay installed unless you remove them separately.

## Path 3: one command on a bare server

One command turns a fresh server into a working Veyron VM platform. You do not need to know Kubernetes, FluxVM or Kairon.

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash
```

Supported servers: Ubuntu 24.04 or 26.04, Debian 12 or 13, 64-bit Intel/AMD, with virtualization switched on, at least
8 GB of memory (16 GB or more recommended) and 40 GB of free disk. The server must reach github.com and ghcr.io.

**Status:** the installer's logic is covered by tests with fake `k3s`, `helm` and `curl` ([Tests](#tests)). The
installer itself was not part of the live test ([what has been tested](reference.md#what-has-been-tested)), and
neither was the one-line `curl | sudo bash` form. To install on a cluster you already have, use [path 1](#path-1-release-binary),
[deploy.md](deploy.md) or [getting-started.md](getting-started.md).

## If the image download fails

The installer downloads `ghcr.io/zyvorai/veyron:<version>`. The default version is the one in `Cargo.toml`, which on
`main` can be ahead of the newest [published version](#published-versions); then add `--version` with a published one, or
`--build-from-source`. The package is public, so otherwise a failure means no network path to ghcr.io, a mirror you set with `--image`, or a version that was
never published. Without access, build on the server instead (about 45-60 minutes, about 12 GB of memory including swap):

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash -s -- --build-from-source
```

## Success

When it finishes it prints the address, the admin sign-in and a setup code:

```
  Open:  https://<server-ip>:30151/console

  Sign in:
    Username:  admin
    Password:  <24 random characters>

  Save this now. It is shown only once.
  A copy is saved on this server in /root/veyron-admin-credentials.txt (readable by root only).

  Setup code:  4F7K-92QD
```

Open the address (the browser warns about the certificate; that is expected on a new server) and enter the setup code in
the setup wizard. No tokens or API keys are printed.

## Your first sign-in

1. Open the address the installer printed. The user name is `admin`.
2. The password is the one shown at the end of the installer, and also saved in `/root/veyron-admin-credentials.txt` on
   the server (mode 0600, root only; read it with `sudo cat /root/veyron-admin-credentials.txt`). The installer shows it
   only once; running it again never prints or changes it.
3. On a brand-new install the setup wizard opens first and lets you choose your own admin password there.
4. Lost it? Anyone with administrator (root) access to the server can read it with:

   ```bash
   sudo k3s kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo
   ```

5. Forgot it, or it was seen by someone it should not have been? Reset it (below).

The sign-in page has the same steps under **Where is my password?**.

### Reset the admin password

Run on the server:

```bash
sudo bash scripts/reset-admin-password.sh
# or, without a copy of the repository:
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/reset-admin-password.sh | sudo bash
```

It generates a new random password, stores it in the Secret `veyron-api-key`, restarts the API (about a minute) and prints
the new password once. It is never written to a log or put on a command line. If `/root/veyron-admin-credentials.txt`
exists it is updated. If you installed with `curl | bash`, the script is also at
`/var/lib/veyron-installer/src/scripts/reset-admin-password.sh`. Tested by `bash scripts/tests/reset-admin-password.test.sh`.

## What it does

1. **Checks the server** and explains each problem in plain words with what to do, for example "Virtualization is switched
   off in the BIOS; turn on Intel VT-x or AMD-V". Nothing is changed if a check fails.
2. **Fixes known host problems**: installs podman, curl, acl and git; adds the AppArmor rules Ubuntu 26.04's Rust coreutils need
   for FluxVM (zyvor-fluxvm PR #1037); gives the console user access to VM sockets (`setfacl` for UID 65532 on
   `/var/lib/fluxvm/instances` plus a `fluxvm.service.d` drop-in with `UMask=0002`); writes the short image-name setting
   `/etc/containers/registries.conf.d/10-docker-io.conf`; creates `/var/lib/kairon-node/image-cache` owned by 65532.
3. **Installs, in order**: k3s (pinned in `scripts/cluster/versions.env`, without traefik and servicelb, so ports 80 and 443 stay free),
   Helm (checksum verified), FluxVM (the official installer, `FLUXVM_VERSION`), Kairon (latest release of the public chart
   `oci://ghcr.io/zyvorai/charts/kairon`; dashboard and console on, `console.vmSocketDir=/var/lib/fluxvm/instances`), then Veyron.
4. **Links them**: creates the `veyron-kairon` Secret from `kairon-system/kairon-console-token`
   (`https://{node_ip}:8090`, TLS verification off, which is fine for a lab; the same as `scripts/deploy-all-remote.sh`).
5. **Waits for health**, then prints the address, the admin sign-in (password once, also saved in `/root/veyron-admin-credentials.txt`) and the setup code.

## Options

| Option | Meaning |
|---|---|
| `--check` | Only check the server and the installation. Changes nothing. Exit code 0 = healthy. |
| `--uninstall` | Remove Veyron and Kairon, and FluxVM and the cluster if this installer put them there. Needs `--yes` or a typed confirmation. Machine disks under `/var/lib/fluxvm` and `/var/lib/kairon-node` are kept. |
| `--build-from-source` | Build the Veyron image on this server with podman (about 45-60 minutes, about 12 GB of memory plus swap). |
| `--version X` / `VEYRON_VERSION` | Veyron version. Default: the version in `Cargo.toml`. |
| `--image REF` / `VEYRON_IMAGE` | Image to run. Default `ghcr.io/zyvorai/veyron:<version>`. |
| `--port N` / `VEYRON_NODE_PORT` | Public port, 30000-32767. Default 30151. |
| `--address HOST` / `VEYRON_ADDRESS` | Address to print instead of the detected IP. |
| `--yes`, `--force` | No questions; continue despite failed checks (not recommended). |

Other environment: `KAIRON_VERSION`, `FLUXVM_VERSION`, `K3S_VERSION`, `HELM_VERSION`, `VEYRON_INSTALL_REF` (source to fetch when run through `curl`).

If the image cannot be downloaded (no network to ghcr.io, or a mirror you set with `--image`), the step fails with a message telling you to use `--build-from-source`.

## Serving through the Setura gateway (optional)

Set `VEYRON_GATEWAY_HOST=veyron.example.com` to also serve the console at that name through Zyvor's Setura gateway.
Off by default; the port above keeps working. See [setura.md](setura.md).

## Safe to run again

Every step checks whether it is already done and working, and skips if so. Re-running repairs what is missing and never deletes
data: existing Secrets (keys, setup code, HTTPS certificate) are kept, Helm releases are not upgraded behind your back, volumes are untouched.
Progress is recorded in `/var/lib/veyron-installer/state`; the real state of the server is always re-checked, so a stale file never
causes a skip. A failed run says what went wrong; fix it and run the same command again. Everything is logged to
`/var/log/veyron-install.log` (the log never contains the setup code, the admin password, keys or tokens).

## For the setup wizard: the setup code Secret

The installer creates one Secret per install, kept on re-runs:

| | |
|---|---|
| Name / namespace | `veyron-setup-code` in `veyron-system` (label `app.kubernetes.io/managed-by=veyron-installer`) |
| `code` | 8 characters from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`, grouped `XXXX-XXXX` (compare case-insensitively, ignore the dash) |
| `created-at` | UTC time, RFC 3339 |
| `used` | `"false"`. The wizard sets it to `"true"` when setup completes; the code is then no longer valid and the installer stops printing it. |

## The HTTPS certificate

Veyron serves HTTPS with a self-signed certificate that is created **once** and kept in the Secret `veyron-tls`
(`kubernetes.io/tls`, namespace `veyron-system`, mounted at `/certs/tls.crt` and `/certs/tls.key`). It is reused across pod
restarts, upgrades and re-runs of the installer or deploy scripts, so your browser only warns the first time. It is valid
10 years for `veyron-api`, `veyron-api.veyron-system.svc`, `localhost`, `127.0.0.1` and this server's address. An existing
Secret is never overwritten.

Rotate it (browsers will warn once more):

```bash
k3s kubectl -n veyron-system delete secret veyron-tls
# re-run the installer (or the deploy script) to create a fresh one, then:
k3s kubectl -n veyron-system rollout restart deployment/veyron-api
```

Use your own certificate: replace the Secret with one you own, then restart.

```bash
k3s kubectl -n veyron-system delete secret veyron-tls --ignore-not-found
k3s kubectl -n veyron-system create secret tls veyron-tls --cert=fullchain.pem --key=privkey.pem
k3s kubectl -n veyron-system rollout restart deployment/veyron-api
```

With the Helm chart: the chart creates `<release>-tls` the same way (kept across `helm upgrade`); set `tls.existingSecret=<your
Secret>` to use your own, and `tls.extraSANs` to add the node IP or DNS name to the generated one.

## Tests

`bash scripts/tests/install.test.sh` (and `scripts/tests/reset-admin-password.test.sh`) run the installer against fake `k3s`, `helm`, `curl`, `systemctl`, `apt-get`, `podman`
and a fake root directory: preflight failures, a fresh install, idempotent re-run, repair, resume after failure, `--check`,
`--uninstall`, flag parsing and the `curl | bash` bootstrap. It runs in `make scripts-lint` and CI. It checks the installer's logic, not that the real
k3s, FluxVM and Kairon installs work; that needs a clean machine.

## See also

Next: [create your first machine](getting-started.md#4-create-a-vm), [everyday operations](operations.md),
[troubleshooting](troubleshooting.md).
