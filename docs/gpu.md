<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# GPU virtual machines

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Give a VM a whole NVIDIA GPU through PCI passthrough: the VM owns the physical device.

> **Not tested live.** Veyron's part on Kairon is small: it lists GPUs, checks that a node advertises the resource, and
> puts `deviceClaims` on the Machine. It does **not** create the Kubernetes DRA `ResourceClaim` objects or install a
> device plugin or DRA driver. Treat this page as preparation notes, not a proven path.

> **A passthrough GPU VM does not live-migrate.** The device state lives on the card. Live migration is refused with a
> list of blockers; use a cold move (`strategy: "cold"`): stop the VM, then start it on another node.

## 1. Prepare the host

```bash
./scripts/cluster/prepare-gpu-node.sh <host> <user>           # dry run: IOMMU and group isolation
./scripts/cluster/prepare-gpu-node.sh <host> <user> --apply   # bind to vfio-pci, then reboot
./scripts/cluster/preflight-node.sh --gpu <host> <user>       # every NVIDIA function bound to vfio-pci
```

The script binds the GPU and its audio and USB sibling functions together. It checks that the IOMMU
group isolates the card, and prints the BIOS and kernel command-line fix if IOMMU is off; it never
edits the bootloader itself. It uses `softdep` files rather than hard blacklists, so deleting one
file hands the card back to the host.

## 2. Advertise the GPU to the cluster

Install a GPU device plugin or the NVIDIA GPU Operator so that the node's allocatable resources list the GPU
(`nvidia.com/gpu` by default); `GET /api/v1/gpus` shows the inventory per node. Veyron ships no script for this step,
although the API's `GPU_RESOURCE_UNAVAILABLE` message still names one (`enable-gpu-passthrough.sh`) that is not in the
repository.

For the VM to get the device, create a DRA `ResourceClaim` in its namespace for each GPU, named `<vm>-gpu0`,
`<vm>-gpu1` and so on, which is what Veyron writes into the Machine's `deviceClaims`.

## 3. Create a GPU VM

```bash
curl -sk -X POST https://<host>:30151/api/v1/vms \
  -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  -d '{"name":"gpu-vm","template":"ubuntu-24.04","gpu":{"count":1}}'

```

- `gpu` takes `{count, resource_name, vgpu_profile}`; `resource_name` defaults to `nvidia.com/gpu`. `count` is at most
  16 (`400 INVALID_GPU`), and `cpus` on the same request must be 1-256 (`400 INVALID_CPUS`).
- If no node advertises the resource, the API returns `422 GPU_RESOURCE_UNAVAILABLE` and lists what
  is available. Pass `"force": true` when a node is about to join.

Inside the guest, install the standard NVIDIA driver and run `nvidia-smi`.

## Troubleshooting

| Symptom | Fix |
|---|---|
| VM pending with `Insufficient nvidia.com/gpu` | The PCI ids don't match `lspci -nn`, or the card isn't on vfio-pci |
| `no available resource for device` | Another VM holds the card; one card serves one VM |
| Host console goes dark after prep | Expected: the host gave its only GPU away. Keep IPMI or SSH access |
| Live migration is refused | By design. Use a cold move |

## Scope and roadmap

Veyron covers GPUs attached to VMs: the inventory, the create-time preflight and the migration guard. A `vgpu_profile`
only changes the resource name that is requested (`nvidia.com/<profile>`); vGPU has no further support here.

The GPU platform roadmap lives in [Gryvia](https://github.com/zyvorai/gryvia): GPU node
preparation (NVIDIA GPU Operator), GPU-aware job admission with Kueue, tenants, quotas and GPU-hour
metering, and GPU health checks with quarantine and reset. Use Gryvia for containerized training and
inference, and Veyron when the workload needs a full VM.

When both run on one cluster, split GPU nodes with the NVIDIA GPU Operator's
`nvidia.com/gpu.workload.config` label and label VM nodes `vm-passthrough` or `vm-vgpu`. Veyron
refuses a GPU VM whose resource exists only on `container` nodes. It does not yet add node affinity,
so if a resource is advertised on both kinds of node, also pin the VM with a node selector. Veyron's console shows Gryvia's GPU
nodes, tenants and usage on its **Gryvia** page; see [integrations.md](integrations.md#gryvia-gpu-platform).
