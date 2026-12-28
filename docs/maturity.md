# Maturity

What has been tested, what is known to be broken, and the status of each area.

[Back to the README](../README.md)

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
| Agent sandboxes fail on a default install up to v0.8.1 (Firecracker refuses the default network) | Default changed to QEMU on main; commands and undo ran on one node (undo failed when it was overloaded) |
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
| OIDC SSO | Bearer tokens on the API and a console sign-in button ([identity.md](identity.md)) |
| SOC detections and SIEM export | Stable |
| GPU passthrough | Whole GPU; no vGPU support beyond requesting its resource name ([gpu.md](gpu.md)) |
| Atlas (Ceph) protection, Kryton lab machines, Netra, Paqtra | Integration, needs those products |
| Kairon engine | The only VM engine. KubeVirt and CDI support has been removed |
| VM import (h2kvm → Kairon) | Stable (verified live, 2026-10-07) |
| Multi-node live migration on Kairon | API done; hardware matrix needs a second node |
| Release artifacts | 0.8.1: four binaries and `SHA256SUMS`, not signed, no SBOM ([deploy.md](deploy.md#release-binaries)). macOS binaries are not Developer ID signed. The container image is public; the newest is 0.8.1 ([published versions](install.md#published-versions)) |

### Limits

- Consoles, guest exec, logs and VM-state snapshots need the kairon-node relay Secret ([Getting started](getting-started.md#2-deploy-veyron)); the Helm chart does not load it and its default NetworkPolicy blocks the relay ([how Veyron connects to Kairon](install.md#how-veyron-connects-to-kairon)).
- Multi-node live migration has not been run on a hardware matrix.
