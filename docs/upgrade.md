<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Upgrade Veyron

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Upgrade](upgrade.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

**Not tested live.** The commands below are the standard forms for each install path, checked against the chart and the
docs. No upgrade was run for this page. Read what changed first: [CHANGELOG.md](../CHANGELOG.md).

Veyron keeps no database, so upgrading it replaces the program only. Your VMs are Kairon `Machine` objects and keep
running. **Upgrade Kairon first** if the new Veyron needs a newer Kairon (the changelog says so); an older Kairon that
does not serve the `v1beta1` CRDs makes every VM call fail. Kairon and FluxVM have their own upgrade steps
(`kaironctl upgrade`); this page does not cover them.

## What is kept

| Kept across an upgrade | Where |
|---|---|
| API key, admin password, JWT settings | Secret `veyron-api-key`. An existing Secret keeps its values unless you set new ones |
| Session signing key (when you did not set `VEYRON_JWT_SECRET`) | Secret `veyron-session-key` |
| HTTPS certificate | Secret `veyron-tls` (created once, reused) |
| The relay link | Secret `veyron-kairon` |
| Local accounts, SOC and settings, AI settings, the active cluster | Secrets and ConfigMaps in Veyron's namespace (`VEYRON_NAMESPACE`; the chart's `api.namespace`, default `default`): `veyron-users`, `veyron-ai-llm`, `veyron-active-kube-context`, and others |
| Image-store uploads | The `veyron-image-store` PVC |


## Before you start

1. Note the version you run: `veyron --version` (binary) or `helm list -n veyron-system` and
   `kubectl -n veyron-system get deploy -o wide` (cluster).
2. Back up what is not in Git: `kubectl -n veyron-system get secret,configmap -o yaml > veyron-state.yaml` (this file
   holds secrets: store it like one, `umask 077` first). Veyron's own state in `api.namespace` too. See also
   [state-backup.md](state-backup.md).
3. Run `veyron preflight --strict` with the new binary against your environment to catch configuration problems.

## Release binary (path 1)

Replace the file and restart. Keep the old file so you can go back.

```bash
V=v<new-version>; A=linux-amd64    # for example the next release on the releases page; A as in install.md
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/veyron-$A
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/SHA256SUMS
grep " veyron-$A\$" SHA256SUMS | (sha256sum -c - 2>/dev/null || shasum -a 256 -c -)     # expect OK
sudo cp /usr/local/bin/veyron /usr/local/bin/veyron.previous
chmod +x veyron-$A && sudo install -m 0755 veyron-$A /usr/local/bin/veyron
veyron --version
```

Then stop `veyron api-serve` (Ctrl-C, or `systemctl restart` if you run it from a unit) and start it again with the
same environment file and certificate as before ([install.md](install.md#path-1-release-binary)). Check
`/api/v1/health` with your key.

**Roll back:** `sudo install -m 0755 /usr/local/bin/veyron.previous /usr/local/bin/veyron` and restart.

## Helm (path 2)

The chart is in the repository, so upgrading means moving the checkout to the new tag, then running `helm upgrade` with
the image tag pinned. Do not rely on the chart's default tag `latest`. A release can ship without an image
([published versions](install.md#published-versions)); check that the tag exists first.

```bash
cd veyron && git fetch --tags && git checkout v<new-version>
helm upgrade veyron ./charts/veyron -n veyron-system --reset-then-reuse-values --set image.tag=<new-version>
kubectl -n veyron-system rollout status deploy/veyron-api
```

(The release name and Deployment name are the ones from `helm list -A`; the installer and the examples here use
`veyron`, and the Deployment is `veyron-api`.)

**The `--reuse-values` pitfall.** Plain `--reuse-values` re-applies the values from your last install and ignores the
defaults of the new chart, so a value added in the new chart version is missing and templates can fail or silently
use the wrong behaviour. `--reset-then-reuse-values` (Helm 3.14 or newer) starts from the new chart's defaults, then
re-applies what you set before; that is the safe form here. The other safe form is to pass the same `-f values.yaml`
file you installed with, plus your new `--set image.tag=...`, and no `--reuse-values`. Either way, keep your values in
a file you can re-read.

Settings you changed in the console (SSO, AI model, rules) live in ConfigMaps and Secrets, not in Helm values, so
`helm upgrade` does not touch them. Check afterwards that the two chart gaps are still handled
(`integrations.existingSecret` for the relay, and the NetworkPolicy) with
[how Veyron connects to Kairon](install.md#how-veyron-connects-to-kairon).

**Roll back:**

```bash
helm history veyron -n veyron-system
helm rollback veyron <revision> -n veyron-system
```

`helm rollback` restores the chart and values of that revision. It does not undo changes made by the new version to
data (for example a ConfigMap an upgraded Veyron rewrote), so read the changelog for such notes.

An `ImagePullBackOff` after an upgrade usually means the new tag does not exist (tags have no `v`: `0.8.1`) or, if you
use a private mirror, that its pull Secret is gone or expired.

## Plain manifests and `deploy-remote.sh`

Re-run the script or re-apply the manifests from the new checkout. `./scripts/deploy-remote.sh <host> <user>` rebuilds
the image on the node and reapplies; it reuses the stored credentials and keeps the TLS certificate. `--quick` only
re-applies manifests and does not rebuild.

## The one-command installer (path 3)

Re-running the installer is safe, but it does not upgrade Helm releases behind your back
([install.md](install.md#safe-to-run-again)). Upgrade Veyron on such a server with the Helm steps above, using the
release name from `helm list -A`. Not verified.

## After an upgrade

- Open **Operations → Health** in the console.
- `veyron doctor` from a workstation.
- `veyron --version` on the binary you run, and the image tag in `kubectl -n veyron-system get deploy -o wide`.
