<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Install Veyron on a bare server

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

One command turns a fresh server into a working Veyron VM platform. You do not need to know Kubernetes, FluxVM or Kairon.

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash
```

Supported servers: Ubuntu 24.04 or 26.04, Debian 12 or 13, 64-bit Intel/AMD, with virtualization switched on, at least
8 GB of memory (16 GB or more recommended) and 40 GB of free disk. The server must reach github.com and ghcr.io.

**Status:** the installer's logic is covered by tests with fake `k3s`, `helm` and `curl` ([Tests](#tests)). The
installer itself was not part of the live test ([what has been tested](reference.md#what-has-been-tested)). To install on
a cluster you already have, use [deploy.md](deploy.md) or [getting-started.md](getting-started.md).

## If the image download fails

The installer downloads `ghcr.io/zyvorai/veyron:<version>`, and that package cannot be pulled anonymously (checked
2026-12-08). Without access, build on the server instead (about 45 minutes, about 12 GB of memory including swap):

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
| `--build-from-source` | Build the Veyron image on this server with podman (about 45 minutes, about 12 GB of memory plus swap). |
| `--version X` / `VEYRON_VERSION` | Veyron version. Default: the version in `Cargo.toml`. |
| `--image REF` / `VEYRON_IMAGE` | Image to run. Default `ghcr.io/zyvorai/veyron:<version>`. |
| `--port N` / `VEYRON_NODE_PORT` | Public port, 30000-32767. Default 30151. |
| `--address HOST` / `VEYRON_ADDRESS` | Address to print instead of the detected IP. |
| `--yes`, `--force` | No questions; continue despite failed checks (not recommended). |

Other environment: `KAIRON_VERSION`, `FLUXVM_VERSION`, `K3S_VERSION`, `HELM_VERSION`, `VEYRON_INSTALL_REF` (source to fetch when run through `curl`).

If the image cannot be downloaded, the step fails with a message telling you to use `--build-from-source`.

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
