<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Running Veyron on a public cloud (EKS, GKE, AKS, k3s on a cloud VM)

[Docs home](README.md) · [Install](install.md) · [Deploy](deploy.md) · [Several clusters](multicluster.md) · [Identity](identity.md) · [Troubleshooting](troubleshooting.md)

**Proof level: nothing on this page was run on a cloud.** No cloud account was used. What was run: `helm lint`,
`helm template` and `kubeconform` on the chart and the three example values files, and the chart tests
(`scripts/tests/chart-cloud.test.sh` and `scripts/tests/chart-kubeconfig.test.sh`, no cluster), plus `cargo test` for the
cluster DNS detection. The multi-architecture image build and the `-cloud` image were **never built** by the author (no
container daemon was available); the pull request check that builds both architectures is the first real run. Everything about cloud load balancers, cloud DNS, IAM,
secret managers and peering below is **unverified**: annotation names are from memory of the vendor and controller
documentation, so check each against the current docs. The only live-tested cluster setup for Veyron is k3s on one Ubuntu VM
([install.md](install.md#path-2-in-the-cluster-helm-or-manifests)).

Veyron is a Rust binary (console, HTTPS API, CLI) that talks to the Kubernetes API of a cluster running
[Kairon](https://github.com/zyvorai/zyvor-kairon). It has no notion of cloud accounts, regions or instance types, so
"Veyron on a cloud" means: run the Helm chart (or the binary) next to a Kairon cluster that lives on cloud VMs. The wider
design is in the FluxVM repository under `docs/cloud/`
([products/veyron.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/cloud/products/veyron.md)).

## What you need

| Need | Notes |
|---|---|
| A cluster with Kairon `v1beta1` CRDs | Kairon needs KVM on its nodes, so nested virtualization or bare metal. That is Kairon's requirement and is covered in the FluxVM cloud docs, not here. Veyron itself needs no KVM and no privileges |
| `linux/amd64` or `linux/arm64` nodes for the Veyron pod | Images from 0.8.0 on are multi-arch. 0.7.1 and older are amd64 only, see [Architecture](#architecture) |
| Egress to `ghcr.io` | The image is public, anonymous pull, no pull Secret ([deploy.md](deploy.md#container-image)). Private clusters need a NAT or a registry mirror (`image.repository` plus `imagePullSecrets`) |
| A DNS name and a certificate for the console | Browsers should not see the self-signed certificate. See [Exposing the console](#exposing-the-console) |
| A public HTTPS identity provider, if you want SSO | See [Sign-in with Haven or another OIDC issuer](#sign-in-with-haven-or-another-oidc-issuer) |

## Architecture

The release workflow builds `ghcr.io/zyvorai/veyron` (and `ghcr.io/zyvorai/veyron:<version>-cloud`, see
[Cloud kubeconfigs](#cloud-kubeconfigs-exec-plugins-or-static-credentials)) as one multi-arch index: **linux/amd64 and
linux/arm64**, one digest, signed once. The Dockerfile cross-compiles the static musl binary on an amd64 runner (no
emulated Rust build) and only the small Alpine runtime stage runs under QEMU. A pull request builds both architectures
without pushing (`.github/workflows/ci.yml`, job "Docker Build").

- **Releases up to and including 0.7.1 are amd64 only.** On a cluster with mixed pools keep `nodeSelector:
  {kubernetes.io/arch: amd64}` while you pin one of those tags: on an arm64 node the pod fails with `exec format error`.
- **0.8.0 is the first release built with this workflow.** The three example files pin `0.8.0` with `image.variant: cloud` and
  no architecture selector, so arm64 node pools (AWS Graviton, GCP Axion and Tau T2A, Azure Ampere and Cobalt) can run the
  Veyron pod. The published `0.8.0` and `0.8.0-cloud` tags are multi-arch indexes (amd64 and arm64 entries seen in the registry
  on 2026-12-20). Not run on any arm64 node yet; see the gaps list.
- Kairon's own arm64 status is separate and not covered here.

## Exposing the console

The chart's default is `service.type: NodePort`, `nodePort: 30151`, HTTPS with a self-signed certificate. That suits k3s
on a VM where you open one port. On a managed cluster you normally want a name and a real certificate instead.

| Choice | Use it when | Cost |
|---|---|---|
| **NodePort 30151** (default) | One VM running k3s; a lab; you reach it over a VPN, ssh tunnel or an allow-listed security group | Opens 30151 on every node; self-signed certificate (browser warning, or set `tls.existingSecret`); on EKS, GKE and AKS nodes usually sit in private subnets, so it is hard to reach |
| **Service `LoadBalancer`** (`service.type: LoadBalancer`) | You want a cloud load balancer straight to the pod and are fine with the pod's certificate, or you give it a real one with `tls.existingSecret` | One cloud load balancer per Service; annotations differ per cloud (see examples); TCP passthrough means no host-based routing |
| **Ingress** (`ingress.enabled: true`) | You already run an ingress controller and cert-manager, want one load balancer for several apps, and a trusted certificate | Needs the controller to speak **HTTPS to the pod** (the API serves TLS itself); long-lived console and log streams need generous proxy timeouts |

How the chart helps (all off or unchanged by default, so existing installs render byte-for-byte the same, apart from one
duplicate label line removed from the Deployment metadata):

- `service.annotations`, `service.externalTrafficPolicy`, `service.loadBalancerSourceRanges` (only with `LoadBalancer`).
- `ingress.enabled`, `ingress.className`, `ingress.annotations`, `ingress.hosts`, `ingress.tls`. The chart renders one rule
  per host, path `/` (Prefix), to the Service on `service.port`. Use `service.type: ClusterIP` when only the ingress needs it.
- `api.clusterDns` and `service.nodePort` feed `VEYRON_CLUSTER_DNS` and `VEYRON_API_NODE_PORT` (see below).

### Ingress with ingress-nginx and cert-manager (example, unverified)

```bash
helm upgrade --install ingress-nginx ingress-nginx/ingress-nginx -n ingress-nginx --create-namespace \
  -f <cloud ingress-nginx values>        # NLB / GKE / Azure annotations: see the FluxVM repo deploy/cloud/helm/
# cert-manager and a ClusterIssuer (Let's Encrypt HTTP-01 needs port 80 reachable from the internet;
# for an internal load balancer use a DNS-01 solver or a private CA)
helm upgrade --install veyron-api oci://ghcr.io/zyvorai/charts/veyron -n veyron-system --create-namespace \
  -f charts/veyron/examples/values-eks.yaml        # or -gke / -aks
```

The key lines of the example values are:

```yaml
service: {type: ClusterIP}
ingress:
  enabled: true
  className: nginx
  annotations:
    nginx.ingress.kubernetes.io/backend-protocol: "HTTPS"   # the pod serves HTTPS
    nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"  # console and log streams
    cert-manager.io/cluster-issuer: letsencrypt-staging
  hosts: [veyron.example.com]
  tls: [{secretName: veyron-public-tls, hosts: [veyron.example.com]}]
```

The ingress certificate (`veyron-public-tls`, made by cert-manager) is the one browsers see. It is separate from the pod's
own certificate (`tls.*`), which ingress-nginx does not verify by default. If you want it verified, give the pod a
certificate from your private CA with `tls.existingSecret` and configure the controller accordingly (not tried).

The native controllers (AWS Load Balancer Controller `alb` class, GKE `gce` Ingress, Azure Application Gateway) are not
covered by an example: each needs backend-protocol HTTPS, health-check and certificate settings of its own that were not
checked.

Things to check that no one has run:

- **WebSocket and long streams.** The console uses console tickets and streaming; confirm a VNC or serial console and
  `veyron logs --follow` survive the controller's idle timeouts.
- **Rate limit and audit behind an ingress.** ~~Rate limit keys on the peer address.~~ Resolved by `VEYRON_TRUSTED_PROXIES`
  (chart `rateLimit.trustedProxies`): set it to the ingress controller's pod or node range and Veyron reads the client
  from the right-most untrusted `X-Forwarded-For` entry, for the rate limiter, the sign-in limiter and the audit log
  (`client_ip` label). Unset (the default) it is the peer address as before, and the header is ignored. Covered by unit
  tests and a chart render test; not run behind a real cloud load balancer. Only `X-Forwarded-For` is read, not
  `Forwarded`. SSO, MFA and WebAuthn endpoints still key their own limits on the peer. If the controller does not
  preserve the client address (an `externalTrafficPolicy: Cluster` service source-NATs it), the header is the only
  source, so set `externalTrafficPolicy: Local` or use a proxy-protocol / L7 load balancer that sets the header.
- **`VEYRON_PUBLIC_HOST`.** Set it (for example `extraEnv`) so the HTTP-to-HTTPS redirect target is fixed and does not follow
  the Host header. The chart does not expose the redirect port, so this matters only if you add it.
- **`VEYRON_CORS_ORIGINS`** stays unset for a same-origin console.

### Cluster DNS and the NodePort variables

`VEYRON_CLUSTER_DNS` and `VEYRON_API_NODE_PORT` feed the egress rules offered to VM guests so a guest agent can reach Veyron and
cluster DNS (`src/kairon/egress.rs`), and the resolver written into guest cloud-init (`src/templates/mod.rs`).

- **Cluster DNS is detected.** `api.clusterDns` is empty by default and the chart then omits `VEYRON_CLUSTER_DNS`. The API
  takes the first IPv4 `nameserver` of the pod's `/etc/resolv.conf`, which is the cluster DNS Service on EKS, GKE, AKS and
  k3s alike (default `dnsPolicy: ClusterFirst`), and falls back to the k3s address `10.43.0.10` only when that file has none.
  This needs **0.8.0 or later**: 0.7.1 ignores the empty value and uses `10.43.0.10`, so with a 0.7.1 image on a cloud
  set `api.clusterDns` yourself. A value you set always wins and installs that set it are unchanged. Override it (for example
  with `hostNetwork` or a custom `dnsPolicy`) from `kubectl -n kube-system get svc kube-dns -o jsonpath='{.spec.clusterIP}'`.
  Detection is unit-tested (parsing, precedence, fallback); it was not run in a pod.
- `VEYRON_API_NODE_PORT` follows `service.nodePort`. With `ClusterIP` or `LoadBalancer` the node-port rule has no Service
  behind it; whether guest-agent callbacks then work through the cluster IP or pod CIDR rules was not tested.

## Secrets from a cloud secret manager (optional, unverified)

The chart takes secrets from Kubernetes Secrets. Nothing in Veyron talks to a cloud secret manager. If you use one, sync it
into a Kubernetes Secret first and point the chart at that Secret. Two common ways, neither tried with Veyron:

**External Secrets Operator** (a `SecretStore` per cloud: AWS Secrets Manager, GCP Secret Manager, Azure Key Vault):

```yaml
apiVersion: external-secrets.io/v1
kind: ExternalSecret
metadata: {name: veyron-kairon, namespace: veyron-system}
spec:
  refreshInterval: 1h
  secretStoreRef: {kind: ClusterSecretStore, name: cloud-secrets}   # your store
  target: {name: veyron-kairon}
  data:
    - {secretKey: KAIRON_NODE_CONSOLE_TOKEN, remoteRef: {key: veyron/kairon-console-token}}
    - {secretKey: VEYRON_KAIRON_NODE_URL,    remoteRef: {key: veyron/kairon-node-url}}
```

**Secrets Store CSI driver** with `syncSecret` to create the Kubernetes Secret (it only exists while a pod mounts the
volume, so the Veyron pod would need a mount of its own; the chart has no value for that, use `extraEnvFrom` with the synced
Secret and add the volume with a patch or your own overlay).

Then:

```yaml
integrations:
  existingSecret: veyron-kairon      # envFrom: KAIRON_NODE_CONSOLE_TOKEN, VEYRON_KAIRON_NODE_URL, ...
oidc:
  existingSecret: veyron-oidc        # must hold every VEYRON_OIDC_* key; the other oidc.* values are then ignored
```

Console credentials: leave `auth.apiKey` and `auth.adminPassword` empty for a random first install, or pass them with
`--set-file`. `helm template` and Argo CD cannot read the generated Secret ([deploy.md](deploy.md#2-helm)).
Pod identity annotations (IRSA, GKE Workload Identity, Azure Workload Identity) go in `serviceAccount.annotations`; the
examples carry them as commented blocks. **Veyron itself calls no cloud API**, so you need them only for the External
Secrets Operator or CSI driver (which have their own service accounts), not for Veyron.

## Sign-in with Haven or another OIDC issuer

SSO needs the identity provider to be reachable **from the Veyron pod** (discovery, token exchange and JWKS) and **from the
browser** (the authorization redirect), so on a cloud the issuer needs a public (or at least routable) HTTPS URL with a
certificate the pod trusts. Details for Haven, claim mapping and role mapping are in [identity.md](identity.md#signing-in-with-haven)
and [sso.md](sso.md). On a cloud:

```yaml
oidc:
  issuer: https://auth.example.com/realms/demo
  clientId: veyron
  redirectUris: [https://veyron.example.com/api/v1/auth/sso/callback]   # exact match, https
  roleClaim: veyron_group          # the verified Haven workaround, see identity.md
  existingSecret: veyron-oidc      # or clientSecret via a Secret; do not commit it
```

- Register the **same** redirect URI at the provider. It must be the public console URL (the ingress host), not a node IP.
- Haven needs Veyron 0.7.1 or newer (ES256); the examples pin `image.tag: "0.8.0"`.
- The default NetworkPolicy allows egress to port 443 on any address, so an issuer on 443 works without `extraEgress`. An
  issuer on another port needs a rule.
- Pods on private subnets need NAT egress to the issuer. An issuer behind a **private CA** needs `extraCABundle`
  (see [Private CA bundle](#private-ca-bundle)).
- The Haven sign-in was tested on k3s only. No cloud issuer (Entra ID, Google, Cognito) was tried.

## The Kairon relay across subnets, VPCs and peering

Consoles, guest exec, logs and snapshots go from Veyron to `kairon-node` on **each node** at `http(s)://<node-ip>:8090`
with one shared bearer token (`src/kairon/relay.rs`). Veyron fills `{node_ip}` per VM; a fixed address makes every other
node answer "VM not found".

1. Create the relay Secret (namespace of the release) with the token read from the Kairon cluster, without printing it:

   ```bash
   kubectl create secret generic veyron-kairon -n veyron-system \
     --from-file=KAIRON_NODE_CONSOLE_TOKEN=relay-token \
     --from-literal=VEYRON_KAIRON_NODE_URL='https://{node_ip}:8090' \
     --from-literal=VEYRON_KAIRON_NODE_TLS_INSECURE=1       # only for a self-signed relay certificate
   ```

   Set `integrations.existingSecret=veyron-kairon`. The chart does not load `veyron-kairon` by name
   ([deploy.md](deploy.md#2-helm)).

2. Allow the egress. The default NetworkPolicy blocks 8090. Allow the **node addresses** (not one Kairon address), for
   example the node subnet of the Kairon cluster:

   ```yaml
   networkPolicy:
     extraEgress:
       - to:
           - ipBlock: {cidr: 10.20.0.0/16}     # Kairon node subnet; a peered VPC range works the same
         ports:
           - {port: 8090, protocol: TCP}
   ```

3. Open the path in the cloud: the node security group, firewall rule or NSG must accept TCP 8090 from the Veyron pods
   (or nodes, depending on the CNI's SNAT), and routes must exist (VPC peering, Transit Gateway, VNet peering, VPN).
   With a cluster-IP-only CNI mode that hides pod addresses, the source address Kairon sees is the node's.

Relay security on a cloud is the weak part, and the design notes say so: the default URL is plain `http://` with one
shared token for every node. Prefer `https://` and a network that does not leave your private address space. Do not expose
port 8090 on a public address. Per-cluster settings now exist (next section); TLS defaults for cloud installs are still the
single `VEYRON_KAIRON_NODE_URL`, which is plain `http://` unless you set it.

### Per-cluster relay settings

When the API is pointed at another cluster (a kubeconfig context, see [multicluster.md](multicluster.md)), that cluster's
relay may have another URL template, token or CA. `VEYRON_KAIRON_RELAY_CLUSTERS_FILE` names a TOML or JSON file keyed by the
**context name**; every field is optional and inherits from the single default pair:

```toml
[clusters.prod-eks]
urlTemplate  = "https://{node_ip}:8090"
tokenFile    = "/etc/veyron/relay-secrets/prod-eks.token"     # a mounted Secret key; tokens are never inline
caBundleFile = "/etc/veyron/relay-secrets/prod-eks.ca.pem"    # PEM; replaces the default trust store for this relay
tlsInsecure  = false
```

With the chart, create one Secret holding the tokens and CA bundles, and map names to its keys; the chart renders the file
(a ConfigMap with key names only) and mounts both:

```yaml
kaironRelay:
  secretName: veyron-relay          # kubectl create secret generic veyron-relay --from-file=prod-eks.token=... --from-file=prod-eks.ca.pem=...
  clusters:
    prod-eks: {urlTemplate: "https://{node_ip}:8090", tokenSecretKey: prod-eks.token, caSecretKey: prod-eks.ca.pem}
```

Behaviour: no file, or a cluster not listed, is exactly the old single pair. A listed cluster never falls back to the
default token if its own token file cannot be read (that would send one cluster's token to another's relay), and an invalid
file fails relay calls instead of being ignored. Files are re-read on each call, so a rotated Secret needs no restart.
Tokens and CA contents are not logged, shown in errors or printed by `Debug`. Tested with two fake relays on loopback
(different tokens, 401 on a mix-up) and chart renders; **not tested against a real Kairon relay, an https relay with a
private CA end to end, or two real clusters**. Per-cluster `VEYRON_KAIRON_RELAY_<CLUSTER>_*` environment variables were
not built (context names are not valid variable names); the file is the only form. The API still talks to one cluster at
a time, so this selects settings for the active cluster; it does not make several relays usable at once.
There is also `VEYRON_KAIRON_NODE_CA_FILE` for the default pair.

## Several clusters, several clouds

What exists ([multicluster.md](multicluster.md), read from `src/multi_cluster` and `src/api/handlers/clusters.rs`;
**not tested live**):

- One Veyron API lists every context of **one kubeconfig file** and points itself at **one** of them (the active one) for
  **all users**. It does not merge clusters.
- `GET /api/v1/clusters`, `GET /api/v1/clusters/:name/sync`, `POST /api/v1/clusters/:name/activate`. The console shows the
  list only; sync and activate have no button.
- A kubeconfig must be mounted on the pod with `KUBECONFIG` set: `kubeconfig.existingSecret` in the chart does that
  (below). In-cluster service accounts alone do not work for a second cluster.
- Veyron's own state (users, settings) stays on the cluster where the API started.

What that means across clouds, and what is missing:

- **Reaching another cloud's API server.** The kubeconfig contexts must point at an API endpoint the Veyron pod can reach
  (public endpoint with an allow-list, or a private endpoint over peering/VPN). Not tried.
- **Credentials.** See the next section: a static ServiceAccount token works in the plain image; the usual cloud
  kubeconfigs with an exec plugin need the `-cloud` image.
- ~~**Relay settings are one set per API** (`VEYRON_KAIRON_NODE_URL`, one token).~~ Resolved for the active cluster:
  per-cluster URL template, token, CA and TLS mode, see
  [Per-cluster relay settings](#per-cluster-relay-settings). Still open: it is one active cluster at a time, and none of
  it was tested against a real second cluster.
- **No merged VM list and no per-cluster credentials.** ~~No fleet view.~~ A read-only **Fleet** page and
  `GET /api/v1/fleet/clusters` now list the kubeconfig's clusters side by side ([multicluster.md](multicluster.md#the-fleet-page-read-only-first-version)).
  Still open: per-user cluster switching (activation is one cluster for everyone), merged VM lists, per-cluster
  credentials. The design notes list "real multi-cluster" as a large piece of work, mostly not started.
- ~~**No cloud inventory.**~~ Cloud, region, zone and instance types are now read from node labels and `providerID`
  (`unknown` when a cluster does not set them). Not verified on a real EKS, GKE or AKS cluster. The Clusters page's
  region column still reads `unknown` until a later change reuses the detection.
- **Prices are mostly placeholders.** FinOps and chargeback still use the unit rates from `VEYRON_PRICE_*`. New: shipped
  list-price tables (`src/finops/prices/{aws,gcp,azure}.json`, embedded; list price, on-demand, Linux, not live, may be
  stale) are looked up by detected cloud, region and instance type, and `GET /api/v1/costs/pricing` reports `node_prices` as
  `list price` or `placeholder` per row. **Only Azure has entries (four SKUs, `eastus`, from the Azure Retail Prices API,
  retrieved 2026-12-20). The AWS and GCP files are empty**: their prices were visible only on third-party aggregators, which
  were not used. Still open: more regions and SKUs, AWS and GCP entries from vendor sources, refreshing the data, and
  feeding the node prices into chargeback (the per-vCPU and per-GiB unit rates are unchanged). Not shown in the console yet.
- For two sites under one control plane (one cluster stretched over WireGuard) see [multi-site.md](multi-site.md).

## Cloud kubeconfigs: exec plugins or static credentials

The chart mounts a kubeconfig from a Secret you create. The Secret is mounted read-only at `/etc/veyron/kubeconfig` and
`KUBECONFIG` is `/etc/veyron/kubeconfig/<key>` (`kubeconfig.key`, default `config`). A pod with HOME set to an `emptyDir`
`/tmp` lets plugins keep a token cache; the root filesystem stays read-only.

```yaml
kubeconfig:
  existingSecret: veyron-kubeconfig
```

The kubeconfig must work **without a browser and without a person**: no `az login` device flow, no `gcloud auth login`.
Two ways:

**1. Static credential (plain image, recommended to start).** A ServiceAccount token per remote cluster. Not run against a
real cluster for this page; check each command against your Kubernetes version.

```bash
# On the REMOTE cluster (context "remote"): an account for Veyron and the same rules as the chart's ClusterRole
kubectl --context remote -n kube-system create serviceaccount veyron-remote
kubectl --context home get clusterrole veyron -o yaml   # the rules Veyron needs; create an equivalent ClusterRole on remote
kubectl --context remote create clusterrolebinding veyron-remote --clusterrole=veyron --serviceaccount=kube-system:veyron-remote
# A long-lived token Secret (Kubernetes 1.24 and later do not create one for you)
kubectl --context remote -n kube-system apply -f - <<'EOF'
apiVersion: v1
kind: Secret
metadata:
  name: veyron-remote-token
  annotations: {kubernetes.io/service-account.name: veyron-remote}
type: kubernetes.io/service-account-token
EOF
TOKEN=$(kubectl --context remote -n kube-system get secret veyron-remote-token -o jsonpath='{.data.token}' | base64 -d)
CA=$(kubectl --context remote -n kube-system get secret veyron-remote-token -o jsonpath='{.data.ca\.crt}')
SERVER=https://API-SERVER-ADDRESS      # an endpoint the Veyron pod can reach: public with an allow-list, or private over peering / VPN
```

Write `kubeconfig` with one context per remote cluster (the token is a secret: do not commit the file):

```yaml
apiVersion: v1
kind: Config
clusters:
  - name: remote
    cluster: {server: https://API-SERVER-ADDRESS, certificate-authority-data: <CA from above>}
users:
  - name: veyron-remote
    user: {token: <TOKEN from above>}
contexts:
  - name: remote
    context: {cluster: remote, user: veyron-remote}
current-context: remote
```

```bash
kubectl create secret generic veyron-kubeconfig -n veyron-system --from-file=config=./kubeconfig
helm upgrade veyron-api ... --set kubeconfig.existingSecret=veyron-kubeconfig
```

The token does not expire until you delete the Secret, so scope the ClusterRole narrowly and rotate by recreating it.

**2. Exec plugins (the `-cloud` image).** Select the image with `image.variant: cloud` (the chart then uses `<tag>-cloud`,
`latest` becomes `latest-cloud`) or set the tag yourself (`image.tag: 0.7.2-cloud`). The variant is the plain image plus
three static binaries on `PATH`, each downloaded at a pinned version and **checked against a SHA256** in the Dockerfile:

| Binary | Version | For | Source of the checksum |
|---|---|---|---|
| `aws-iam-authenticator` | 0.7.25 | EKS | `authenticator_0.7.25_checksums.txt` of the GitHub release |
| `gke-gcloud-auth-plugin` | 0.5.22 | GKE | the component checksum in Google's `components-2.json` (rapid channel, build 20261204081843) |
| `kubelogin` | 0.2.23 | AKS (Entra ID) | the `.sha256` files of the GitHub release |

Not included: the **AWS CLI v2**. Its Linux build needs glibc and the image is Alpine (musl). A kubeconfig made by
`aws eks update-kubeconfig` calls `aws eks get-token` and will not work as is. Edit the user entry to use the authenticator
instead:

```yaml
users:
  - name: eks-prod
    user:
      exec:
        apiVersion: client.authentication.k8s.io/v1beta1
        command: aws-iam-authenticator
        args: [token, -i, CLUSTER-NAME]
```

GKE and AKS kubeconfigs name `gke-gcloud-auth-plugin` and `kubelogin` already (for AKS use `kubelogin convert-kubeconfig
-l spn` or `-l workloadidentity` on a workstation first; a device-code login cannot run in a pod). The plugin still needs
**credentials in the pod**: IRSA / EKS Pod Identity, GKE Workload Identity or Azure Workload Identity through
`serviceAccount.annotations` (see the examples), or environment variables from `extraEnvFrom`. Whether Veyron's Kubernetes
client runs a kubeconfig exec plugin in every code path was **not checked**, and none of the three plugins was run in a pod.
The build runs `--version` of each plugin as a smoke test.

## Private CA bundle

For an OIDC issuer, Prometheus, an LLM endpoint or a git remote behind a private CA:

```bash
kubectl create configmap corp-ca -n veyron-system --from-file=ca.crt=./corp-ca.pem     # or a Secret
```
```yaml
extraCABundle:
  existingConfigMap: corp-ca      # or existingSecret; not both
  key: ca.crt
```

How it works: Veyron has no CA-bundle setting of its own, but its HTTP clients (rustls with the platform's roots) and `git`
read `SSL_CERT_FILE` and, when it is set, trust **only** that file. An init container (same image) therefore writes the
image's system roots followed by your PEM into an `emptyDir` file, and `SSL_CERT_FILE` points at it. No Rust change. Not
affected: the Kubernetes client (it trusts the CA of its kubeconfig or service account), and a client that sets its own
trust (the discovery transport takes a CA per source). Unit tests and chart tests cover the rendering; a real private-CA
handshake was not run.

## k3s on a cloud VM

The simplest and the only live-tested shape: one Ubuntu VM (with KVM available to Kairon), k3s, Kairon, Veyron. Follow
[install.md](install.md); the NodePort default works as is. On a cloud VM additionally:

- Open **TCP 30151** (and nothing else for Veyron) in the security group, firewall rule or NSG, only to your own CIDRs. Never
  `0.0.0.0/0`. The FluxVM repository's `deploy/cloud/` OpenTofu modules do this by CIDR (never applied either).
- Put the public IP or name in `tls.extraSANs` so the generated certificate matches, or use `tls.existingSecret`.
- The k3s DNS address `10.43.0.10` is the chart default, so `api.clusterDns` needs no change.
- Without an ingress controller, put a reverse proxy (Caddy, nginx) on the VM in front of 30151, or use an ssh tunnel.

## Sizing

From the chart defaults (not measured on a cloud): the pod requests **50m CPU / 128Mi** and is limited to **1 CPU / 1Gi**;
the image-store volume is **50Gi** `ReadWriteOnce` (kept on uninstall). Keep `replicaCount: 1`: console tickets, rate limits
and the login limiter live in each pod's memory ([deploy.md](deploy.md#2-helm)). A single small node (2 vCPU, 4 GiB) is enough
for the pod itself. The disk class for the image store is yours to choose (`imageStore.storageClass`: EBS gp3, Persistent
Disk balanced, Azure managed-csi); the uploaded images are served to `kairon-node` from the Veyron API's address, so the
nodes must reach the Service. Losing the volume loses uploads, not VMs.

## Scheduling and availability

All of these are chart values and are covered by `scripts/tests/chart-cloud.test.sh`:
`nodeSelector`, `tolerations`, `affinity`, `topologySpreadConstraints` (labelSelector filled in for you),
`priorityClassName`, `podDisruptionBudget` (on by default, `maxUnavailable: 1`; with one replica this lets a node drain
proceed and takes Veyron down briefly), `serviceAccount.annotations`, `podAnnotations`, `podLabels`.

## Verification checklist

Offline, no cluster (this was done):

- [ ] `helm lint charts/veyron -f charts/veyron/examples/values-<cloud>.yaml`
- [ ] `helm template` the same, then `kubeconform -strict -ignore-missing-schemas`
- [ ] `bash scripts/tests/chart-cloud.test.sh` (and `chart-oidc`, `chart-gateway`)

On a real cluster (**not done**; mark each when you do it):

- [ ] Pod `Running` on an amd64 node (and on an arm64 node with a multi-arch release); image pulled from `ghcr.io/zyvorai/veyron` without a Secret
- [ ] `kubectl -n veyron-system exec deploy/veyron-api -- veyron preflight --strict` has no `fail` ([deploy.md](deploy.md#preflight-veyron-preflight))
- [ ] `veyron doctor` from the pod or a workstation: cluster reachable, Kairon CRD present, relay token set
- [ ] The console loads at the public name with a trusted certificate; the HTTP port is closed or redirected
- [ ] Sign in with the bootstrap admin; change the password; SSO sign-in lands on `/console` with the expected role
- [ ] A VM console, `veyron logs --follow` and a snapshot work through the relay (every node, not one)
- [ ] From a pod outside the Veyron namespace the API port is unreachable except through the ingress or load balancer
- [ ] `kubectl -n veyron-system get networkpolicy,pdb,svc,ingress` shows what you expect; `veyron-api-image-store` is `Bound`
- [ ] An upgrade (`helm upgrade`) keeps the Secrets and the image-store volume

## Proof levels and gaps

| Item | Level |
|---|---|
| Chart renders with the three cloud example files, lints, passes `kubeconform` | Run (offline) |
| Chart tests for scheduling, PDB, annotations, LoadBalancer fields, Ingress, DNS and node port | Run (offline), 50 checks |
| Chart tests for `kubeconfig.existingSecret`, `extraCABundle`, `image.variant`, empty `api.clusterDns` | Run (offline), 44 checks |
| Cluster DNS detection from `/etc/resolv.conf` | Unit-tested (parser, precedence, fallback); not run in a pod |
| Multi-arch image (amd64 + arm64) and the `-cloud` image | Published as `0.8.0` and `0.8.0-cloud`; the registry index lists amd64 and arm64 entries (checked 2026-12-20). **Not run** on an arm64 node, and the cloud plugins were not run in a pod |
| Pinned plugin downloads | Checksums compared with the vendors' own files and recomputed on the downloaded files; plugins not run |
| Cloud load balancer annotations, ingress-nginx, cert-manager, IRSA / Workload Identity | Written from memory, **never applied** |
| External Secrets Operator and CSI examples | Written from memory, **never applied** |
| Haven sign-in | Tested on k3s only |
| Kairon relay across peered networks | **Not tested**; relay itself tested on one node |
| Multi-cluster across clouds | **Not tested**; the feature is not tested live at all |

Gaps found while writing this page (struck through when resolved, with what remains):

1. ~~No arm64 image.~~ Multi-arch image build added (amd64 + arm64). Built and published as 0.8.0. Open: not run on arm64 by the author; releases up to
   0.7.1 stay amd64 only.
2. ~~Cloud kubeconfigs with exec plugins will not work in the pod; no documented static-credential recipe.~~ Static-credential recipe
   and the `-cloud` image added. Open: no AWS CLI v2 (glibc), so `aws eks get-token` kubeconfigs need the
   `aws-iam-authenticator` form; plugins not run in a pod.
3. **One relay URL and token per API**, plain `http://` by default, shared by every node; no per-cluster settings.
4. **One active cluster for everyone**; no fleet view, no region or cloud data.
5. ~~No chart value for a private CA bundle, for mounting a kubeconfig~~ `extraCABundle` and `kubeconfig.existingSecret` added. Open: no
   value for a Secrets Store CSI volume.
6. **Guest-agent callbacks** assume NodePort or cluster IP rules from `egress.rs`; behaviour with `LoadBalancer` or
   `Ingress` only was not tested.
7. **Prices** are environment-variable placeholders, not cloud price data.
8. **The chart does not expose the HTTP redirect port** (5150).
9. ~~Cluster DNS defaulted to the k3s address~~ Detected from the pod's resolv.conf (0.8.0 and later); open: not run in a pod.
