# Run Veyron in the cluster

Build on a node and deploy, sign in, and create a first VM. Helm and plain manifests are in [install.md](install.md#path-2-in-the-cluster-helm-or-manifests).

[Back to the README](../README.md)

## Deploy

`ghcr.io/zyvorai/veyron` is public (no pull Secret needed). Pin `image.tag`
([docs/deploy.md](deploy.md#container-image)). Without it, build the image on the node. The script copies GuestKit from a
sibling `../guestkit` checkout (or `GUESTKIT_SRC`) and stops if it is missing:

```bash
git clone https://github.com/zyvorai/veyron.git && git clone https://github.com/zyvorai/zyvor-guestkit guestkit   # GuestKit as a sibling of veyron/
REF=$(sed -n 's/^[[:space:]]*GUESTKIT_REF:[[:space:]]*\([0-9a-f]*\).*/\1/p' veyron/.github/workflows/ci.yml | head -n1)   # pinned in the workflow; do not copy a hash from a document
(cd guestkit && git fetch origin "$REF" && git checkout "$REF") && cd veyron
./scripts/deploy-remote.sh <node-host> <ssh-user>     # build on the node, deploy to veyron-system
```

Open `https://<node-ip>:30151/console` and sign in as `admin`. There is no default password: a first install generates a
random password and API key and keeps them on redeploy (see [Default credentials](getting-started.md#default-credentials)).
Read them on a machine with `kubectl` access to the cluster:

```bash
kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo   # console password
umask 077
{ printf 'X-API-Key: '; kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.api-key}' | base64 -d; echo; } > api-key.hdr
```

Then create a VM from the console, the API or the CLI (the header file keeps the key off the command line):

```bash
curl -sk -H @api-key.hdr -H 'Content-Type: application/json' \
  -X POST https://<node-ip>:30151/api/v1/vms \
  -d '{"name":"demo","template":"ubuntu-24.04","cpus":2,"memory":"4Gi"}'
```

This request sets no login. Veyron sets no password, so add your SSH key through `cloud_init` if you need to sign in.
First success is the new `demo` VM reaching `Running` in the console. If it stops in `Error`, check the image cache and its ownership.
