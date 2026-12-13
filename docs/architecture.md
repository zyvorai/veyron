<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Architecture

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Veyron is one Rust binary with three faces: a React console, an HTTPS API and a CLI. It keeps no
database of its own. VM state lives in Kubernetes, and Veyron's own settings (alert rules,
policies, budgets, SOC state) live in labeled ConfigMaps.

```mermaid
flowchart LR
  browser["Browser: Veyron console"] --> api["veyron API :5151"]
  cli["veyron CLI"] --> kapi
  api --> kapi["Kubernetes API"]
  kapi --> crds["kairon.zyvor.dev CRDs: Machine, MachineSnapshot, ..."]
  crds --> controller["kairon-controller"]
  controller --> node["kairon-node"]
  node --> vmm["FluxVM: QEMU, Cloud Hypervisor, Firecracker"]
  vmm --> kvm["KVM"]
  api -->|"console and guest exec relay :8090"| node
```

## Components

| Component | Role |
|---|---|
| **Console** (`frontend/`) | Vite + React app served at `/console`, embedded in the binary. Light and dark themes in the Zyvor design system. |
| **API** (`src/api/`) | Axum over TLS. Auth (API keys, local accounts, JWT, OIDC), role checks per route, rate limiting, WebSocket console proxy. |
| **CLI** (`src/cli/`, `src/handlers/`) | `veyron api-serve` (the API and console), `veyron mcp` (stdio bridge to `/mcp`), and VM commands (`create`, `list`, `start`, `snapshot-*`, `deploy`, `generate`, `tui`) that use your kubeconfig. |
| **Kairon** | The VM engine. A `Machine` is desired state; `kairon-controller` places it and `kairon-node` runs it on FluxVM. |

## The console

The top nav groups every page; ⌘K finds any of them.

| Group | Pages |
|---|---|
| **Overview** | Mission Control, Consoles, Monitoring, Topology |
| **Compute** | Machines, Nodes, GPUs, Gryvia, Template Foundry, Images and ISOs, Pods, Workloads, Migrations, Maintenance |
| **Storage and network** | Volumes, Snapshots, Snapshot schedules, Backups, Storage health, Orphan volumes, Atlas, DR and Velero, Networks, Cilium, Policies & ingress, Netra, Paqtra, Network access |
| **Security** | Alerts, Security (SOC), Threat hunting, Security findings, Compliance, Audit log, Users and roles |
| **Operations** | Workflow center, Health, Costs, Recommendations, SLOs, Incidents, Events |
| **Platform** | Operators, Helm releases, Namespaces and quotas, GitOps and catalog, Custom resources, Clusters |
| **AI** | Veyron AI, Proposals, Investigations, Sandboxes, Models |
| **Settings** | Accounts, policy and integrations |

Each VM has its own page with the tabs **Info**, **Events**, **Guest**, **Network**, **Protection**, **YAML** and
**Ops**. Actions a role may not perform are hidden or disabled.

## How a VM request flows

1. The console or CLI sends a VM spec: template, CPU, memory, disks, network, cloud-init.
2. Veyron expands the template (`src/templates/`) into a `VMConfig` and lowers it into a Kairon
   `Machine`: resources, image (OCI references resolved to a digest), volumes, port forwards,
   structured cloud-init, and device claims for GPUs.
3. Kairon schedules and runs the Machine. Veyron reads `status.phase`, node, guest IPs and resource
   usage back for the console.
4. Console, serial and guest commands (patching, RDP enable, `fstrim`) go through the kairon-node
   relay on port 8090 with a bearer token, so there is no per-VM pod to exec into.

Features with no Kairon equivalent return `501 Not Implemented` with a JSON reason, rather than
pretending to work.

### Kairon is the only engine

Kairon serves the VM API; KubeVirt and CDI support has been removed.

Migrated VMs come in through `POST /api/v1/imports`: h2kvm (`--deploy-kairon`) or the console's
import form hands Veyron a disk URL and its SHA-256, and Veyron creates a Machine that boots it. The relay URL
and token go in an optional `veyron-kairon` Secret (`VEYRON_KAIRON_NODE_URL`, `KAIRON_NODE_CONSOLE_TOKEN`), which the deployment loads if present.

Images come from Kairon's catalog. Uploads (`PUT /api/v1/image-store/:name`) stream into a content-addressed store
on the `veyron-image-store` PVC; `POST /api/v1/machine-images` publishes an upload, or any URL plus
SHA-256, as a cluster-scoped Kairon `MachineImage`. A VM names the image (`image`) or an ISO
(`iso`), kairon-controller pins its source and digest before scheduling, and kairon-node downloads
it from Veyron into its digest-keyed cache. ISOs attach as SATA CD-ROMs on a blank root disk;
`root_volume` puts the root disk on a PVC that kairon-node fills from the image on first start.

A few things behave differently on Kairon:

- **Stop** powers the VM off (`Halted`) and keeps its disk; start boots the same disk again.
- **Restoring a disk snapshot** creates a new VM (`<vm>-restored-<stamp>`) instead of rewinding
  the original. VMs without volumes get VM-state checkpoints, which restore in place.
- **SSH/RDP expose** uses a port forward declared when the VM was created, or a routable guest IP.
  Guests on user-mode NAT can't be exposed afterwards, and the API says so with a 409.
- **Backup restore** needs the VM stopped first.
- **Restart** is power off, wait, power on; it finishes even if the request is dropped
  ([operations.md](operations.md#start-stop-restart-pause)).

Kairon nodes need an image cache (`KAIRON_IMAGE_CACHE_DIR`, writable by kairon-node) before
any VM that boots from an image (templates or imports) can start; Veyron pins template image
tags to a digest when it creates the Machine.

## Day-2 operations

All of these are API routes, and most are console actions too:

- **Compute:** CPU and memory hotplug, run strategy, bulk start, stop, restart, migrate and delete.
- **Nodes:** cordon and uncordon; drain through migration.
- **Guests:** OS patching with an optional pre-snapshot, disk space reclaim.
- **Self-healing:** dry-run by default; restarts failed VMs with a per-VM cooldown when enabled.
- **Data:** snapshots, restores, clones, backups, orphaned-volume cleanup (dry-run by default),
  storage-class migration, Velero, and Atlas-backed Ceph snapshots and off-cluster backups.
- **Platform:** installed versions, capacity headroom, capability probes
  (`GET /api/v1/platform/capabilities`).

## Source map

| Path | What lives there |
|---|---|
| `src/api/http_server.rs` | Server, TLS, middleware, WebSocket upgrade, console proxy |
| `src/api/handlers/` | One module per API area (VMs, snapshots, SOC, costs, GPUs, ...) |
| `src/api/auth_context.rs` | Minimum role for every route |
| `src/kairon/` | Kairon CRD models, VMConfig to Machine conversion, relay client |
| `src/kube/` | Kubernetes client wrapper and VM queries |
| `src/config/` | `VMConfig` schema and builder, `~/.config/veyron/config.toml` |
| `src/templates/` | OS templates |
| `src/soc/` | Security events, detections, SIEM export |
| `charts/veyron`, `deploy/k8s.yaml` | Helm chart and plain manifests (keep their RBAC in sync) |
