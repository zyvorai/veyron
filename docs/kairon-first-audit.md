# Kairon-first audit

Veyron grew up on KubeVirt. KubeVirt and CDI support has been removed (branch
`refactor/remove-kubevirt`): Veyron is Kairon-only (Kairon control plane `kairon.zyvor.dev`
Machines on the FluxVM runtime). This page is the historical record of the audit that classified
each KubeVirt touchpoint (`VirtualMachine`, `VirtualMachineInstance`,
`VirtualMachineInstanceMigration`, CDI `DataVolume`, `virt-launcher` pods, `virt-handler`) as
**converted** (done in the earlier change), **delete** or **left**. Rows marked "removed in
refactor/remove-kubevirt" were the KubeVirt-only ones.

Scope counted: 104 files in `src/api/handlers`, 62 Rust files that call a KubeVirt accessor
(`list_vms_for_scope`, `list_vms`, `list_all_vms`, `get_vm`, `list_vmis*`, `get_vmi`), ~35 more
that name KubeVirt CRDs or `virt-*` components directly.

## Approach taken

Rather than patch ~60 call sites one by one, the KubeVirt accessors on `KubeClient` are made
backend-aware. On Kairon they list/get `Machine`s and return a **read-only projection**
(`kairon::compat::machine_as_vm` / `machine_as_vmi`: name, namespace, labels, annotations,
creation time, vCPU, memory, readiness, printable status, node, guest IP). Writers never use
the projection; they go through `vm_backend::VmBackend`.

| Accessor | Kairon behaviour |
|---|---|
| `list_vms_for_scope`, `list_vms`, `list_all_vms`, `list_vm_objects` | Machines as `VirtualMachine` |
| `get_vm` | Machine as `VirtualMachine` (404 if absent) |
| `list_vmis_for_scope`, `list_vmis`, `list_all_vmis`, `get_vmi` | placed Machines as `VirtualMachineInstance` |

## Handlers and background consumers

| Consumer | Data source | Kairon-aware now? | Action |
|---|---|---|---|
| handlers/capacity, security (2), experience (4), storage, monitoring, metrics, rdp, compliance | `list_vms_for_scope` | yes (accessor) | converted |
| web/vm.rs `get_vm` guards (7 sites), atlas, self_healing, dr, disks (get) | `get_vm` | yes (accessor) | converted; mutating paths already use `VmBackend` |
| handlers/heatmap, nodes (VMs per node), web/resources `vmis_per_node`, network, rdp, vmis | VMI list | yes (accessor; direct `Api<VMI>` replaced) | converted |
| ai/incidents (detect, metrics), ai/predictive VMI lists | VM/VMI list | yes | converted |
| copilot advisors (node, forecast, gitops, performance, backup, security sentinel, cilium, compliance, briefing, cost, scheduling, SLO, search, storage doctor, velero DR, doctor, guest inspector, network lens), soc collect/detections/asm, copilot dispatch | `list_vms_for_scope` / `get_vm` | yes (accessor) | converted |
| tenant_admission, handlers/vm.rs (CLI list/get), handlers/gitops, observability | `list_vms`/`list_all_vms`/`get_vm` | yes (accessor) | converted (read-only) |
| VM list, topology, namespaces, costs, quotas, compliance, guest fs, snapshots, migrations list | Machines | yes (earlier PRs) | done |
| handlers/migrations (create/cancel VMIM) | `VirtualMachineInstanceMigration` | create/cancel: no | delete; Kairon uses `MachineMigration` via `VmBackend::migrate` / `cancel_migration` (removed in refactor/remove-kubevirt) |
| copilot/migration_advisor | VMIM list | no | delete or rewrite on `MachineMigration` (removed in refactor/remove-kubevirt) |
| ai/predictive `drain_proposal`, ai/policy, ai/models, ai/intent (`Api<VirtualMachine>` get/patch) | KubeVirt VM objects | no | left: writes/patches need Machine equivalents (`VmBackend`) (removed in refactor/remove-kubevirt) |
| ai/incidents + predictive launcher-pod restart signals (`kubevirt.io=virt-launcher`) | virt-launcher pods | no (empty on Kairon, no pod per VM) | delete; Kairon equivalent: Machine `status.conditions` and kairon-node health (removed in refactor/remove-kubevirt) |
| handlers/backups (VirtualMachineSnapshot, non-Kairon branch) | KubeVirt snapshots | Kairon branch exists | delete KubeVirt branch (removed in refactor/remove-kubevirt) |
| handlers/dr (`Api<VirtualMachine>` at 250, 338), backup/verify, handlers/backup.rs | KubeVirt VM objects | partial | left: DR restore targets (removed in refactor/remove-kubevirt) |
| handlers/images, machine_images, import_* | CDI DataVolume | Kairon branch (MachineImage) | delete CDI branch (removed in refactor/remove-kubevirt) |
| handlers/gpus, kube/gpu_inventory, vGPU | KubeVirt hostDevices | no | delete; Kairon equivalent: DRA `deviceClaims` (removed in refactor/remove-kubevirt) |
| handlers/guest_ops, windows, vm_rdp, vm_internet, vm_data_disk, guestkit_client | virt-launcher pod exec/selector | Kairon relay paths exist | delete pod-exec path (removed in refactor/remove-kubevirt) |
| handlers/logs, feature_context, opencost (virt-launcher pod joins) | virt-launcher pods | no | delete / rewrite on Machine labels (removed in refactor/remove-kubevirt) |
| sandbox/kubevirt.rs | KubeVirt sandboxes | Kairon sandbox exists | delete (removed in refactor/remove-kubevirt) |
| snapshots (crds, restore, manager, types), operator_crds, multi_cluster, config/*, kube/converter, kube/types | KubeVirt CRD types and converters | n/a | delete with the KubeVirt arm (removed in refactor/remove-kubevirt) |
| MCP tools (`src/mcp`) | go through `ToolCtx.kube` -> accessors above | yes | converted |

## Removal stage

Everything marked "delete" or "left" above was removed in `refactor/remove-kubevirt`, together
with the `BackendKind::KubeVirt` arm and `VEYRON_VM_BACKEND=kubevirt`, the KubeVirt install and
preflight steps, and the KubeVirt docs and monitoring rules. The rows still describe the state
before removal.
