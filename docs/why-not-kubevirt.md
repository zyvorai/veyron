# Veyron and Kairon next to KubeVirt

A one-node comparison measured on 2026-10-04, and the start path side by side.

[Back to the README](../README.md)

## Why not KubeVirt?

KubeVirt turns every VM into a Pod. That means a scheduler round-trip, an image pull, a `virt-launcher` container, libvirt and domain XML on the path to every boot. Each layer is one more thing to patch, one more log to read and one more process to crash at 2 a.m. We measured what it costs.

<table>
<tr>
<td align="center" width="33%"><h2>14x</h2>lighter idle control plane<br><sub>63 MiB vs 905 MiB</sub></td>
<td align="center" width="33%"><h2>7.4x</h2>faster to SSH, 5 VMs at once<br><sub>24.8 s vs 184.7 s (p50)</sub></td>
<td align="center" width="33%"><h2>10 / 10</h2>VMs up at N=10<br><sub>KubeVirt: 0 of 10 in 600 s</sub></td>
</tr>
</table>

![Kairon vs KubeVirt benchmark: 14x lighter idle control plane, 2.9x faster to SSH for one VM, 7.4x for five, 10 of 10 vs 0 of 10 at ten](assets/readme-benchmark.jpg)

Same node, same Ubuntu 24.04 image, same 1 vCPU / 512 MiB guest, same readiness probe (the guest's SSH banner), one script driving both, run back to back on 2026-10-04 against **KubeVirt v1.9.0**. Method and caveats (the raw output is not published yet): [Kairon benchmark](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/benchmarks/kairon-vs-kubevirt.md).

To be fair about it: **per-VM memory is the same** (both run the same QEMU), and the N=10 run was on a shared lab host, so read it as "the pod-per-VM path breaks first under pressure", not as KubeVirt's density ceiling. The win is the control plane and the start path, and that is exactly the part you wait on.

## The start path, side by side

![KubeVirt: 8 hops from VirtualMachine to KVM with a pod per VM. Kairon: 5 hops from Machine to KVM, no pods](assets/readme-path.jpg)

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

## Network at kernel speed

[![Network at kernel speed: every VM behind a kernel-verified eBPF program on its own interface](assets/readme-ebpf.jpg)](ebpf.md)

Every VM sits behind a kernel-verified eBPF program on its own interface: FluxVM's VM edge, declared on
the Kairon `Machine`. Policy changes are map writes (about 100-120 ms p50, never an allow-all window).
Drops come with a reason. Connection tracking is designed to move with a live-migrated VM; live migration with the
eBPF edge has not been run.
[Network at kernel speed →](ebpf.md)
