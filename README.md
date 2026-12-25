<div align="center">

# Veyron

[Client overview (PDF)](docs/Veyron-Client-Overview.pdf)

[![CI](https://github.com/zyvorai/veyron/actions/workflows/ci.yml/badge.svg)](https://github.com/zyvorai/veyron/actions/workflows/ci.yml)
[![License: Zyvor Production 2.0](https://img.shields.io/badge/License-Zyvor_Production_2.0-1d1d1f.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-one_binary-dea584?logo=rust)](Cargo.toml)
[![Engine: Kairon](https://img.shields.io/badge/Engine-Kairon-0071e3)](https://github.com/zyvorai/zyvor-kairon)
[![Website](https://img.shields.io/badge/Website-zyvorai.github.io%2Fveyron-2997ff)](https://zyvorai.github.io/veyron/)

[![Book a demo](https://img.shields.io/badge/Book_a_demo-0071e3?style=for-the-badge)](https://zyvor.dev/schedule?utm_source=github&utm_medium=veyron&utm_campaign=readme_hero)
[![30-day PoC](https://img.shields.io/badge/30--day_PoC-000000?style=for-the-badge)](https://zyvor.dev/poc?utm_source=github&utm_medium=veyron&utm_campaign=readme_hero)
[![Quickstart](https://img.shields.io/badge/Quickstart-0a84ff?style=for-the-badge)](#quickstart)

![Veyron: real VMs, no pods pretending](docs/assets/readme-hero.jpg)

### Real VMs. No pods pretending.

**Veyron is the command center for virtual machines on Kubernetes.** A browser console, an HTTPS API and a CLI in one Rust binary. Underneath, [Kairon](https://github.com/zyvorai/zyvor-kairon) and [FluxVM](https://github.com/zyvorai/zyvor-fluxvm) run every VM straight on KVM: no `virt-launcher` pod, no libvirt, no operator zoo.

**0 pods per VM** · **7.4x faster to SSH than KubeVirt** · **4 hypervisors** · **Day-2 ops built in** · **SSO, RBAC and a SOC**

</div>

---

## See it

![Mission Control: machines running, host CPU, VM memory and alerts above a live fleet map](docs/assets/console-mission.png)

| Virtual machines | VM details |
|---|---|
| ![Virtual machines list: status, vCPU, memory, host and address](docs/assets/console-vms.png) | ![VM details panel: CPU, memory, guest OS, host, address, and Console, Stop, Pause actions](docs/assets/console-dark.png) |
| **Veyron AI** | **Clusters** |
| ![Veyron AI panel with suggested questions and a built-in advisor answer](docs/assets/console-ai.png) | ![Known clusters: demo and demo-b healthy, dev marked No Kairon](docs/assets/console-clusters.png) |

- **A live fleet map.** Mission Control opens with the health headline, host CPU and VM memory, and every host with its VMs around the control plane.
- **A details panel from any row.** Open a VM without leaving the list: usage, guest OS, host, address, then Console, Stop, Pause or More.
- **Ask about your fleet.** The assistant panel offers questions for the VM you are looking at. With no model configured it answers from the built-in advisors and says so; every change it wants to make is a proposal you approve.
- **More than one cluster.** The Clusters page syncs each kubeconfig context, shows its health, VM and node counts, and switches the console to it. A cluster without Kairon is labelled **No Kairon**, not "Unreachable". Accounts and API keys always stay on the home cluster, so switching does not sign anyone out.

A top nav with mega-menus, a ⌘K palette for everything, and a dark theme by default. Screenshots are from a single-node test install, not a mock-up.

---

## Why not KubeVirt?

KubeVirt turns every VM into a Pod. That means a scheduler round-trip, an image pull, a `virt-launcher` container, libvirt and domain XML on the path to every boot. Each layer is one more thing to patch, one more log to read and one more process to crash at 2 a.m. We measured what it costs.

<table>
<tr>
<td align="center" width="33%"><h2>14x</h2>lighter idle control plane<br><sub>63 MiB vs 905 MiB</sub></td>
<td align="center" width="33%"><h2>7.4x</h2>faster to SSH, 5 VMs at once<br><sub>24.8 s vs 184.7 s (p50)</sub></td>
<td align="center" width="33%"><h2>10 / 10</h2>VMs up at N=10<br><sub>KubeVirt: 0 of 10 in 600 s</sub></td>
</tr>
</table>

![Kairon vs KubeVirt benchmark: 14x lighter idle control plane, 2.9x faster to SSH for one VM, 7.4x for five, 10 of 10 vs 0 of 10 at ten](docs/assets/readme-benchmark.jpg)

Same node, same Ubuntu 24.04 image, same 1 vCPU / 512 MiB guest, same readiness probe (the guest's SSH banner), one script driving both, run back to back on 2026-10-04 against **KubeVirt v1.9.0**. Method, raw JSON and caveats: [Kairon benchmark](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/benchmarks/kairon-vs-kubevirt.md).

To be fair about it: **per-VM memory is the same** (both run the same QEMU), and the N=10 run was on a shared lab host, so read it as "the pod-per-VM path breaks first under pressure", not as KubeVirt's density ceiling. The win is the control plane and the start path, and that is exactly the part you wait on.

---

## How it works

![The stack: Veyron on top, the Kubernetes API, Kairon, FluxVM, four hypervisors, and Linux KVM on your hardware](docs/assets/readme-stack.jpg)

| Layer | What it does |
|---|---|
| **Veyron** | What you touch. Console, API and CLI; templates, day-2 operations, snapshots, SSO, SOC. Turns "Ubuntu 24.04, medium" into a Kairon `Machine`. Keeps no database. |
| **Kubernetes** | The source of truth. `Machine` custom resources, RBAC through one ServiceAccount, Veyron settings in labeled ConfigMaps. |
| **Kairon** | The VM engine. `kairon-controller` places Machines on real allocatable capacity; `kairon-node` on each host runs them and puts an eBPF edge on every VM tap. Go standard library only. |
| **FluxVM** | The VMM layer on each host. One REST API for four hypervisors, a vsock guest agent instead of SSH, fork and warm pools. No libvirtd, no XML. |
| **Hypervisor** | Your pick per Machine: **QEMU/KVM** for full VMs and Windows, **Cloud Hypervisor** for lean Linux, **Firecracker** for microVMs, or FluxVM's own in-tree Rust hypervisor. |
| **KVM** | Linux KVM on your hardware, including GPU passthrough. |

---

## The start path, side by side

![KubeVirt: 8 hops from VirtualMachine to KVM with a pod per VM. Kairon: 5 hops from Machine to KVM, no pods](docs/assets/readme-path.jpg)

| | **Veyron + Kairon** | **KubeVirt** |
|---|---|---|
| A VM is | A `Machine`: its own CRD and lifecycle | A Pod in disguise (`virt-launcher`) |
| Pods per running VM | **0** | 1 |
| Path to KVM | `kairon-node` → FluxVM REST → KVM | `virt-handler` → `virt-launcher` → libvirt → QEMU |
| libvirt on the boot path | **No** | Yes |
| Hypervisors | **QEMU, Cloud Hypervisor, Firecracker, FluxVM** | QEMU |
| Idle control plane | **63 MiB, 3.5m CPU** | 905 MiB, 30.2m CPU |
| 1 VM, create to SSH | **23.7 s** | 67.6 s |
| 5 VMs, create to SSH (p50) | **24.8 s** | 184.7 s |
| VM networking | eBPF edge per VM: anti-spoof, DNS/SNI policy, flows, pcap | Pod CNI, masquerade, Multus |
| Console, day-2, SOC | **Veyron, built in** | Bring your own UI |

---

## Network at kernel speed

[![Network at kernel speed: every VM behind a kernel-verified eBPF program on its own interface](docs/assets/readme-ebpf.jpg)](docs/ebpf.md)

Every VM sits behind a kernel-verified eBPF program on its own interface: FluxVM's VM edge, declared on
the Kairon `Machine`. Policy changes are map writes (about 100-120 ms p50, never an allow-all window).
Drops come with a reason. Connection tracking is designed to move with a live-migrated VM; live migration with the
eBPF edge has not been run.
[Network at kernel speed →](docs/ebpf.md)

## What you can do with it

| When this happens… | Veyron gives you… |
|---|---|
| Your team needs VMs but nobody wants to hand-write YAML | **Templates and a console.** Ubuntu 26.04, Debian 13, Fedora 44, EL10, Windows Server 2025 and 11: pick, size, boot, then open its screen in the browser. |
| Day 2 means a pile of scripts | **Day-2 operations as buttons and API calls:** hotplug, bulk actions, node maintenance, guest patching, disk reclaim, self-healing. |
| A bad upgrade or a deleted disk turns into an outage | **Snapshots, clones, backups and DR failback**, plus Ceph snapshots and off-cluster S3 backups through [Atlas](https://zyvor.dev). |
| GPU and Windows workloads don't fit generic tooling | **GPU passthrough with a live-migration guard**, and Windows golden images with sysprep and RDP guardrails. |
| You need ISOs and golden images | **An image catalog on Kairon:** upload ISOs and disk images from the console or API, publish versioned `MachineImage`s, install Windows or Linux from an ISO, and keep root disks on a PVC. |
| Everyone shares one admin password | **Admin, write and read-only roles**, multiple keys, local accounts and OIDC SSO with Keycloak, Okta, Auth0 or Azure AD. |
| Security finds exposed VMs after the fact | **A built-in SOC:** detections for public RDP and SSH, policy gaps and drift, export to Elastic, Splunk, Sentinel and QRadar. |
| You're leaving VMware, Hyper-V or Azure | **VM import:** [h2kvm](https://github.com/zyvorai/zyvor-h2kvm) fixes each guest offline and `--deploy-kairon` boots it as a Kairon `Machine` through `POST /api/v1/imports`. Or use the console's import form. |
| You want AI help without giving a bot the keys | **Veyron AI:** an MCP server, incident investigations and forecasts, where every change is a proposal a human approves. |

![Capabilities at a glance: Run, Protect, Observe, Secure, Veyron AI](docs/assets/readme-capabilities.jpg)

Veyron keeps no database: VM state lives in Kubernetes, settings in labeled ConfigMaps, and anything the engine can't do returns `501` with a reason, never a fake success. Details: [docs/architecture.md](docs/architecture.md).

---

## Veyron AI

An operator that asks first: it reads your cluster with your permissions, investigates failures on its own, and turns every change into a proposal a human approves.

![Veyron AI: MCP server, proposals, sandboxes, investigations, forecasts and in-cluster models](docs/assets/readme-ai.jpg)

- **Use it from any agent.** Point Claude, Cursor or your own agent at `https://<node-ip>:30151/mcp` with an API key. Tools are filtered by role, and tools from your other MCP servers can be added too. [Setup](docs/ai.md#mcp-server)
- **Nothing changes by itself.** Change tools draft proposals with the exact API calls, the role required and whether they can be undone. Approval runs them through the normal API and audit trail. [Safety model](docs/ai.md#safety-model)
- **Sandboxes and models in your cluster.** Agents run code in disposable VMs with no network by default, and one click serves llama.cpp or vLLM so nothing leaves your network. [Sandboxes](docs/ai.md#agent-sandboxes) · [Models](docs/ai.md#running-a-model-in-the-cluster) · Sandboxes do not work on a default install ([known issues](#known-issues))

---

## Quickstart

Release binaries for `v0.8.0` are on the [releases page](https://github.com/zyvorai/veyron/releases/tag/v0.8.0). The container image `ghcr.io/zyvorai/veyron` is public (no login to pull). **The release binary is the tested path**; the in-cluster install from the public image was run once (see [docs/install.md](docs/install.md#which-path-should-i-pick)) but not the VM and Kairon relay flow; [docs/install.md](docs/install.md#which-path-should-i-pick) says which of the three paths to pick, and [docs/upgrade.md](docs/upgrade.md) covers upgrading.

**One bare server:** the [installer](docs/install.md) sets up k3s, FluxVM, Kairon and Veyron. It pulls the public image; pass `--build-from-source` only if you cannot reach ghcr.io (about 45-60 minutes):

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash -s -- --build-from-source
```

The rest of this section is for an existing cluster.

### Prerequisites

**Install the dependencies in one step** (Debian or Ubuntu; uses `sudo`):

```bash
git clone https://github.com/zyvorai/veyron.git && cd veyron
./scripts/install-deps.sh
```

It installs the C toolchain, `pkg-config`, OpenSSL headers, `rsync`, SSH, Rust, Node 22, Helm and kubectl; tools that are already new enough are left alone, and downloads are checked against their published SHA-256. It does not create a Kubernetes cluster or install FluxVM or Kairon, and GuestKit is still cloned as shown below. Installing more than one Zyvor product? See [Install the whole stack](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/guides/install-the-stack.md).

- A Kubernetes cluster (k3s works well) whose VM hosts are Linux with `/dev/kvm`.
- [FluxVM](https://github.com/zyvorai/zyvor-fluxvm) on each VM host. It has Linux releases and can also be built from source ([FluxVM quickstart](https://github.com/zyvorai/zyvor-fluxvm#quickstart)).
- [Kairon](https://github.com/zyvorai/zyvor-kairon) in the cluster, serving `v1beta1` CRDs (the public Helm chart `oci://ghcr.io/zyvorai/charts/kairon` `0.10.11` does), plus an image cache on every VM host that UID 65532 can write. Commands: [Getting started, step 1](docs/getting-started.md#1-install-kairon); settings: [docs/deploy.md](docs/deploy.md#kairon-settings).
- To build: `git`, a C toolchain, `pkg-config` and OpenSSL headers (Debian/Ubuntu: `sudo apt-get install -y git curl build-essential pkg-config libssl-dev`). A local binary also needs Rust 1.85 or newer from [rustup](https://rustup.rs) and Node 22 (Ubuntu 24.04's own `nodejs` package is older).
- For the in-cluster route: `kubectl`, SSH and `rsync` access to one node with `sudo`, and **about 12 GB of RAM plus swap on that node. The image build takes about 45-60 minutes on 4 vCPUs** (the number is owned by [docs/install.md](docs/install.md#which-path-should-i-pick)); a 6 GB node without swap ran out of memory.

### Option 1: the binary

Download and check a release binary (also `linux-arm64`, `darwin-amd64`, `darwin-arm64`; signature checks: [docs/deploy.md](docs/deploy.md#release-binaries)):

```bash
V=v0.8.0; A=linux-amd64
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/veyron-$A
curl -fsSLO https://github.com/zyvorai/veyron/releases/download/$V/SHA256SUMS
grep " veyron-$A\$" SHA256SUMS | sha256sum -c -        # macOS: shasum -a 256 -c -
sudo install -m 0755 veyron-$A /usr/local/bin/veyron
```

Or build from source. This needs Rust 1.85 or newer, Node 22 for the embedded console, and a checkout of
[GuestKit](https://github.com/zyvorai/zyvor-guestkit) at `./guestkit` (a path dependency in `Cargo.toml`), at the commit pinned as
`GUESTKIT_REF` in `.github/workflows/ci.yml`. The pin moves, so do not copy a hash from a document: read it from the
workflow.

```bash
git clone https://github.com/zyvorai/veyron.git && cd veyron
git clone https://github.com/zyvorai/zyvor-guestkit guestkit
REF=$(sed -n 's/^[[:space:]]*GUESTKIT_REF:[[:space:]]*\([0-9a-f]*\).*/\1/p' .github/workflows/ci.yml | head -n1)   # the pinned commit
(cd guestkit && git fetch origin "$REF" && git checkout "$REF")
(cd frontend && npm ci && npm run build)                                 # the binary embeds frontend/dist
RUST_MIN_STACK=8388608 cargo build --release --bin veyron               # target/release/veyron
```

The binary reads your kubeconfig (`KUBECONFIG`, `--namespace`/`VEYRON_NAMESPACE`). To run the API and console from it
on a workstation or VM (the same server the in-cluster Deployment runs, `veyron api-serve`):

```bash
umask 077; mkdir -p ~/.config/veyron && cd ~/.config/veyron
{
  printf 'VEYRON_API_KEY=%s\n' "$(openssl rand -hex 24)"        # required, or every request answers 503
  printf 'VEYRON_JWT_SECRET=%s\nVEYRON_JWT_ISSUER=veyron\n' "$(openssl rand -hex 32)"   # needed for console sign-in
  printf 'VEYRON_BOOTSTRAP_ADMIN_PASSWORD=%s\n' "$(openssl rand -hex 16)"   # the console password for user admin
} > api.env                                              # secrets live in this file, not on a command line
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=localhost -keyout tls.key -out tls.crt   # self-signed, for a first try
set -a; . ./api.env; set +a
# from a source build, use target/release/veyron in place of veyron
veyron api-serve --host 127.0.0.1 --port 5151 --tls --tls-cert tls.crt --tls-key tls.key
# console: https://127.0.0.1:5151/console   user admin, password from api.env (omit --tls only behind a TLS-terminating proxy)
```

The full walkthrough, with the check commands and what to add so the console, logs and snapshots work, is
[docs/install.md, path 1](docs/install.md#path-1-release-binary). `/healthz` answers `401` without a key; use
`/api/v1/health` with one.

### Option 2: run it in the cluster

`ghcr.io/zyvorai/veyron` is public (no pull Secret needed). Pin `image.tag`
([docs/deploy.md](docs/deploy.md#container-image)). Without it, build the image on the node. The script copies GuestKit from a
sibling `../guestkit` checkout (or `GUESTKIT_SRC`) and stops if it is missing:

```bash
git clone https://github.com/zyvorai/veyron.git && git clone https://github.com/zyvorai/zyvor-guestkit guestkit   # GuestKit as a sibling of veyron/
REF=$(sed -n 's/^[[:space:]]*GUESTKIT_REF:[[:space:]]*\([0-9a-f]*\).*/\1/p' veyron/.github/workflows/ci.yml | head -n1)   # pinned in the workflow; do not copy a hash from a document
(cd guestkit && git fetch origin "$REF" && git checkout "$REF") && cd veyron
./scripts/deploy-remote.sh <node-host> <ssh-user>     # build on the node, deploy to veyron-system
```

Open `https://<node-ip>:30151/console` and sign in as `admin`. There is no default password: a first install generates a
random password and API key and keeps them on redeploy (see [Default credentials](docs/getting-started.md#default-credentials)).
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

### Which CLI do I use?

Two command lines ship with the stack. They work on the same objects: a VM in `veyron` is a Machine in `kaironctl`.

| | `veyron` | `kaironctl` |
|---|---|---|
| What it is | The day-to-day CLI for VMs, and for the console API | The CLI for Kairon itself |
| Use it to | Create, list, start, stop, clone and delete VMs; templates, profiles, snapshots, backups, cost, audit, the API server (`api-serve`) | Install, upgrade, roll back and uninstall Kairon; `doctor`, `diagnose`, `sysdump`, `selftest`; migrations, evacuation, disaster recovery; Machine `ssh`, `scp`, `port-forward` |
| Talks to | Your kubeconfig, plus each node's relay for `logs`, `snapshot-*` and `backup-*` | Your kubeconfig, plus kairon-ui for `ssh`, `scp` and `port-forward` |
| Start with | `veyron doctor` | `kaironctl doctor` |

Both can create, list and get VMs, ssh, snapshot and back up. If you run Veyron, use `veyron` for those and keep
`kaironctl` for the control plane and for reaching a guest. Details: [docs/cli.md](docs/cli.md).

### Uninstall

Delete the VMs you created through Veyron first; they are Kairon `Machine`s and are not removed with Veyron. For an install made by `deploy-remote.sh`:

```bash
kubectl delete namespace veyron-system          # also deletes the image-store PVC and its uploads
kubectl delete clusterrole veyron veyron-operator
kubectl delete clusterrolebinding veyron veyron-operator
kubectl get crd -o name | grep '\.veyron\.io$' | xargs -r kubectl delete
```

The script also leaves the built images and a source copy in `~/.deployment/veyron` on the node, the credentials file `~/.config/veyron/hosts/<host>.env` on the machine that ran it, and, on Cilium clusters, the egress policies from `deploy/k8s/bootstrap/`. For a Helm install use `helm uninstall veyron -n veyron-system` (the image-store PVC is kept). For a local binary, stop it and delete the checkout. Kairon and FluxVM stay installed.

### Limits

- No public container image.
- Consoles, guest exec, logs and VM-state snapshots need the kairon-node relay Secret ([Getting started](docs/getting-started.md#2-deploy-veyron)); the Helm chart does not load it and its default NetworkPolicy blocks the relay ([how Veyron connects to Kairon](docs/install.md#how-veyron-connects-to-kairon)).
- The multicluster view lists kubeconfig contexts and cannot switch clusters from the console ([docs/multicluster.md](docs/multicluster.md)).
- Multi-node live migration has not been run on a hardware matrix; see [Maturity](#maturity).

Helm, plain manifests, the production checklist and the standalone client tarball are covered in [docs/deploy.md](docs/deploy.md). The first VM, end to end: [docs/getting-started.md](docs/getting-started.md).

---

## Maturity

### Tested in December 2026

One node (k3s, Ubuntu 26.04, KVM), running the code released as `v0.7.0`. It is not a production or multi-node
certification.

| Status | What |
|---|---|
| **Works** | Create a machine · VNC console · restart, including a slow stop · pause and unpause · clone · delete · save a checkpoint · network access page and reachability check · compliance and security findings · audit trail · health · GitOps manifest preview |
| **Experimental** | Incremental S3 backups and agent sessions (experimental in Kairon) |
| **Not yet covered** | Checkpoint restore · live migration · multi-node and HA · backups · CSI disk snapshots · fleet operations · image store · AI assistant and model serving · guest filesystem freeze · packet capture download · SSH and RDP exposure · user roles and SSO · GPU · DR · live fork · backends other than QEMU |

"Not yet covered" means this test did not exercise it. The table below is the project's overall status.

### Known issues

| Issue | State |
|---|---|
| Agent sandboxes (Firecracker) fail on a default install: no guest kernel is present | Open |
| A slow create is cancelled | Fixed on main in FluxVM ([#1082](https://github.com/zyvorai/zyvor-fluxvm/pull/1082)) and Kairon ([#440](https://github.com/zyvorai/zyvor-kairon/pull/440)); not yet re-tested on a host |
| Power actions can take tens of seconds | One cause fixed on Kairon main ([#439](https://github.com/zyvorai/zyvor-kairon/pull/439)); not yet re-tested on a host |
| Memory use is under-reported after a checkpoint restore | Open |

### Overall status

| Area | Status |
|---|---|
| VM lifecycle, templates, browser console | Stable |
| Snapshots, clones, backups, Velero | Stable; Kairon's incremental S3 backups are experimental |
| Day-2 operations (hotplug, bulk, guest patching, self-healing) | Stable |
| API keys, roles, local accounts | Stable |
| OIDC SSO | Bearer tokens on the API; no SSO button in the console yet (it signs in with local accounts or API keys) |
| SOC detections and SIEM export | Stable |
| GPU passthrough | Phase 1 (whole-GPU); vGPU next |
| Atlas (Ceph) protection, Kryton lab machines, Netra, Paqtra | Integration, needs those products |
| Kairon engine | The only VM engine. KubeVirt and CDI support has been removed |
| VM import (h2kvm → Kairon) | Stable (verified live, 2026-10-07) |
| Multi-node live migration on Kairon | API done; hardware matrix needs a second node |
| Release artifacts | `v0.7.0`: four binaries, `SHA256SUMS` with a cosign bundle, SBOM. macOS binaries are not Developer ID signed. The container image is public ([docs/deploy.md](docs/deploy.md#container-image)) |

---

## Docs

| Goal | Document |
|---|---|
| Getting started | [docs/getting-started.md](docs/getting-started.md) |
| Install: which path to pick, release binary, in a cluster, one-command bare server · uninstall | [docs/install.md](docs/install.md) |
| Upgrade and roll back · several clusters | [docs/upgrade.md](docs/upgrade.md) · [docs/multicluster.md](docs/multicluster.md) |
| CLI conventions: exit codes, `-o`, `--yes`, `--dry-run`, the three `logs` | [docs/cli.md](docs/cli.md) |
| Operations · troubleshooting · reference | [docs/operations.md](docs/operations.md) · [docs/troubleshooting.md](docs/troubleshooting.md) · [docs/reference.md](docs/reference.md) |
| Architecture | [docs/architecture.md](docs/architecture.md) |
| Deploy and production checklist | [docs/deploy.md](docs/deploy.md) |
| API, roles and keys | [docs/api.md](docs/api.md) |
| Single sign-on | [docs/sso.md](docs/sso.md) |
| Migrate VMs from VMware, Hyper-V, Azure | [docs/migrate.md](docs/migrate.md) |
| GPU · Windows · multi-site | [docs/gpu.md](docs/gpu.md) · [docs/windows.md](docs/windows.md) · [docs/multi-site.md](docs/multi-site.md) |
| SOC and integrations | [docs/soc.md](docs/soc.md) · [docs/integrations.md](docs/integrations.md) · [SDKs and Ansible](docs/sdks.md) |
| Veyron AI, MCP, Copilot agent | [docs/ai.md](docs/ai.md) · [docs/COPILOT_AGENT.md](docs/COPILOT_AGENT.md) |
| Kairon operations, fork, eBPF | [docs/kairon-ops.md](docs/kairon-ops.md) · [docs/fork.md](docs/fork.md) · [docs/ebpf.md](docs/ebpf.md) |
| Enterprise workflows (durable power ops, tenant quotas, namespace authorization) | [docs/enterprise-workflows.md](docs/enterprise-workflows.md) |
| Native macOS app | [docs/macos-app.md](docs/macos-app.md) |
| Everything, by task | [docs/README.md](docs/README.md) |
| What changed | [CHANGELOG.md](CHANGELOG.md) |

## Develop

```bash
# needs a checkout of zyvorai/zyvor-guestkit at ./guestkit (git fetch origin and git checkout the commit pinned as GUESTKIT_REF in .github/workflows/ci.yml; a plain clone does not include it)
# and a built console (the binary embeds frontend/dist):
(cd frontend && npm ci && npm run build)
make ci                                 # fmt check, clippy, script lint, tests (RUST_MIN_STACK is set for you)
cd frontend && npm install && npm run dev   # console against a local API on :5151
```

Start with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately to **security@zyvor.dev**; see [SECURITY.md](SECURITY.md).

---

## Part of the Zyvor stack

| Product | Role next to Veyron |
|---|---|
| **Veyron** | The console, API and CLI for VMs on Kubernetes |
| **[Kairon](https://github.com/zyvorai/zyvor-kairon)** | The VM engine: `Machine`s on FluxVM and KVM, without KubeVirt |
| **[h2kvm](https://github.com/zyvorai/zyvor-h2kvm)** | Offline guest repair and conversion from vSphere, ESXi, Azure and disk files, landing on Kairon via Veyron |
| **[FluxVM](https://github.com/zyvorai/zyvor-fluxvm)** | The VMM layer under Kairon: QEMU, Cloud Hypervisor, Firecracker and its own hypervisor behind one REST API |
| **[Kryton](https://github.com/zyvorai/zyvor-kryton)** | Machine API for lab and edge Windows/Linux hosts (dockur, libvirt), plus checksum-pinned golden images |
| **[Atlas](https://github.com/zyvorai/zyvor-atlas)** | Storage control plane: Ceph snapshots, clones and S3 backups for VM disks |
| **[Netra](https://github.com/zyvorai/zyvor-netra)** | eBPF network observability: flows, drops, VM lockdown |
| **[Paqtra](https://github.com/zyvorai/zyvor-paqtra)** | Cilium flow history, explained drops, policy posture |
| **[GuestKit](https://github.com/zyvorai/zyvor-guestkit)** | In-guest agent: evidence, diagnosis and repair |

→ [zyvor.dev](https://zyvor.dev)

---

## License

**Free, with no order** ([Veyron Free Use Addendum](FREE-USE-ADDENDUM.md)): evaluate on any number of nodes for 60 days (no production use), or run up to 3 nodes, production included. This applies where other text here says a paid order is needed.

Veyron is source-available under the **[Zyvor Production Licence v2.0](LICENSE)** (SPDX `LicenseRef-Zyvor-Production-2.0`, also in [LICENSES/](LICENSES/LicenseRef-Zyvor-Production-2.0.txt); see [NOTICE](NOTICE)).

- A 30-day trial is available on request from sales@zyvor.dev (a paid evaluation Order at no charge); production and any other use needs a paid Order under the Zyvor Production Licence v2.0.
- **Production use needs a paid Order** from Zyvor AI Labs: INR 67,999 per node per year including 18% GST in India, or USD 686 per node per year excluding tax elsewhere; a node is one server with up to 2 sockets. That covers production clusters, customer workloads, SaaS, managed services, OEM and redistribution, with support options to match.

Buy / get a quote: [zyvor.dev/buy](https://zyvor.dev/buy#veyron) · [sales@zyvor.dev](mailto:sales@zyvor.dev?subject=Veyron). Prices: INR incl. 18% GST in India; US dollars excl. tax elsewhere (VAT, GST or sales tax added where applicable). Pay online by UPI, card or netbanking where a buy page exists; international cards work (charged in rupees). Orders of USD 5,000 or more and quotes are invoiced in USD through Skydo. Custom pricing: contact [sales@zyvor.dev](mailto:sales@zyvor.dev).

Talk to us: [zyvor.dev](https://zyvor.dev). Bugs and feature requests: [GitHub Issues](https://github.com/zyvorai/veyron/issues).

---

<div align="center">

### Run your VM fleet from one place.

[![Book a demo](https://img.shields.io/badge/Book_a_demo-0071e3?style=for-the-badge)](https://zyvor.dev/schedule?utm_source=github&utm_medium=veyron&utm_campaign=readme_footer)
[![30-day PoC](https://img.shields.io/badge/Start_a_30--day_PoC-000000?style=for-the-badge)](https://zyvor.dev/poc?utm_source=github&utm_medium=veyron&utm_campaign=readme_footer)
[![Contact sales](https://img.shields.io/badge/Contact_sales-0a84ff?style=for-the-badge)](mailto:sales@zyvor.dev?subject=Veyron)
[![Star on GitHub](https://img.shields.io/github/stars/zyvorai/veyron?style=for-the-badge&logo=github&label=Star&color=2997ff)](https://github.com/zyvorai/veyron)

</div>
