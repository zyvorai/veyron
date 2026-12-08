<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Windows guests

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Windows Server and desktop VMs: templates, golden images, ISO installs and Remote Desktop.

**Not tested live.** No Windows guest was part of the [live test](reference.md#what-has-been-tested).

## Templates

The `windows`, `windows-2025`, `windows-2022`, `windows-2019` and `windows-11` templates (`src/templates/mod.rs`) set
sizing and ask for Secure Boot or TPM where the release needs it. A Kairon `Machine` takes only part of the template:
firmware security, the disks and images, and catalog ISOs. Hyper-V enlightenments, clock, USB tablet and I/O thread
settings are not passed to Kairon.

Windows templates boot a blank root disk on purpose. The same template serves both an ISO install
(`iso`) and a VM from a golden image (`image`). Veyron sets no Windows password.

## Golden images

The model is: install once, seal with sysprep, publish a versioned image, and give every VM its own
copy-on-write disk on top of it.

1. **Install and seal** a builder VM from the Windows ISO (see the next section): load the
   `viostor` driver from the VirtIO CD when Setup shows no disk, install the drivers and the QEMU
   guest agent, then run `Sysprep.exe /generalize /shutdown /oobe /mode:vm`. A Packer pipeline that
   produces a sealed QCOW2 works just as well.
2. **Upload** the sealed QCOW2 (or VMDK/VHDX/OVA) into Veyron's image store, or host it on any
   HTTP(S) server the nodes can reach.
3. **Publish** it (admin only) as a `MachineImage` of kind `disk`, with a new name per version.
4. **Create VMs** from the catalog:

```bash
curl -sk -X PUT -H "X-API-Key: $VEYRON_API_KEY" --data-binary @ws2022-v3.qcow2 \
  "https://$HOST:30151/api/v1/image-store/ws2022-v3.qcow2"
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/machine-images" \
  -d '{"name":"windows-server-2022-v3","from_store":"ws2022-v3.qcow2","os":"windows",
       "family":"windows-server-2022","version":"v3","cpu":"4","memory":"8Gi","disk_size":"80Gi"}'

curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/vms" \
  -d '{"name":"win01","namespace":"customer-a","template":"windows-2022","disk_size":"150Gi",
       "image":{"name":"windows-server-2022-v3"}}'
```

Kairon caches each image once per node and gives every VM its own overlay, so VMs never share
writes. Publishing a new version changes what future VMs receive and leaves existing VMs alone. Add
`"root_volume":"<pvc>"` to keep the root disk on a PVC instead of the node.

To boot a migrated or externally hosted disk without publishing it, `POST /api/v1/imports` takes a
URL and SHA-256 directly:

```bash
curl -sk -X POST "https://$HOST:30151/api/v1/imports" \
  -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  -d '{"name":"win01","namespace":"customer-a","image_url":"https://images.example/ws2022-v3.qcow2",
       "sha256":"<sha256sum of the file>","cpus":4,"memory":"8Gi","secure_boot":true,"tpm":true}'
```

Migrating existing Windows VMs from VMware or Hyper-V works the same way through h2kvm, which
injects the VirtIO drivers offline first; see [migrate.md](migrate.md).

## Installing from an ISO on Kairon

Kairon attaches ISOs as SATA CD-ROMs, which Windows Setup reads without extra drivers. Upload the
Windows ISO and the virtio-win driver ISO once, then install as many VMs as you like:

```bash
for f in ws2022.iso virtio-win.iso; do
  curl -sk -X PUT -H "X-API-Key: $VEYRON_API_KEY" --data-binary @"$f" \
    "https://$HOST:30151/api/v1/image-store/$f"
done
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/machine-images" -d '{"name":"ws2022-iso","from_store":"ws2022.iso","os":"windows"}'
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/machine-images" -d '{"name":"virtio-win","from_store":"virtio-win.iso","os":"windows"}'

curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/vms" \
  -d '{"name":"win01","template":"windows-2022","iso":"ws2022-iso","disk_size":"80Gi"}'
```

The VM starts with a blank 80 GiB disk, the Windows ISO and (because the template is Windows and a
`virtio-win` image exists) the driver CD. Open the console, load `viostor` from the driver CD when
Setup shows no disk, and finish the install. OVMF boots the installed disk afterwards, so the ISO
can stay attached, but a VM with install media can't live-migrate. Eject both discs once Setup is
done (or use **Eject media** in the console):

```bash
for cd in install drivers; do
  curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" \
    "https://$HOST:30151/api/v1/vms/default/win01/cdroms/$cd/eject"
done
```

To make the result a golden image, run `sysprep /generalize /oobe /shutdown`, then capture it:

```bash
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/vms/default/win01/capture" \
  -d '{"name":"ws2022-gold-v1","os":"windows","cpu":"4","memory":"8Gi"}'
```

Veyron backs up the root disk, stores it and publishes the `MachineImage`; watch
`GET /api/v1/image-captures` (or Images → Uploads in the console). See
[Capture a VM as a golden image](api.md#capture-a-vm-as-a-golden-image).

The console does the same: **Images → New → Upload a file**, then **Create a machine → Boot from → Install from ISO**.

## Unattended setup and domain join

**Not supported on Kairon:** a `Machine` cannot attach a Windows answer file. `POST /vms` with `sysprep_secret` or
`sysprep_config_map` is refused with `422 SYSPREP_UNSUPPORTED`, and a `VMConfig` file with a `sysprep` block fails to
convert, so `veyron create` stops with the same message. Put the answer file and the join in the image or in your
installation media.

## Remote Desktop

```bash
# Turn on RDP inside a running guest (guest agent must be connected; on Kairon this runs
# the same PowerShell through the kairon-node relay)
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" \
  "https://$HOST:30151/api/v1/vms/default/win01/guest-agent/enable-rdp"

# Reach it from inside the cluster network
curl -sk -X PUT -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/vms/default/win01/rdp-expose" -d '{"service_type":"ClusterIP"}'
```

On Kairon, `rdp-expose` needs a port forward declared when the VM was created (`forwards` on
`POST /imports`) or a bridged guest with a routable address. A guest on Kairon's default user-mode
network (`10.0.2.15`) gets a `409` explaining why.

Public RDP (`NodePort` or `LoadBalancer`) is refused with `403` unless `VEYRON_ALLOW_PUBLIC_RDP=1`:
a bare port 3389 puts Windows sign-in on the network with no gateway, MFA or TLS. Use a VPN, a
zero-trust gateway or `kubectl port-forward`. Connect with Microsoft Remote Desktop, or
`sdl-freerdp` on macOS.

## Packer pipeline

For fleets, build images in CI with Packer and QEMU, publish the QCOW2 as a `MachineImage` and manage VMs with
GitOps.
