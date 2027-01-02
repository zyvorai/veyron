<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Kairon / FluxVM operations

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

The reference for what Veyron does through Kairon and FluxVM; day-to-day tasks are in
[operations.md](operations.md). Of this page, only checkpoint save and the Network access page were
[tested live](reference.md#what-has-been-tested).

Every route lives under `/api/v1`; roles follow `src/api/auth_context.rs`
(GET = read-only unless noted).

## Through the kairon-node relay

Needs `VEYRON_KAIRON_NODE_URL` and `KAIRON_NODE_CONSOLE_TOKEN` (the `veyron-kairon` Secret).
From the `veyron` CLI on your own machine, export the same settings: `KAIRON_NODE_CONSOLE_TOKEN`, `VEYRON_KAIRON_NODE_URL='https://{node_ip}:8090'` and, for the relay's self-signed certificate, `VEYRON_KAIRON_NODE_TLS_INSECURE=1`. Without the URL the CLI calls the relay over plain http and gets "Client sent an HTTP request to an HTTPS server".
The relay URL must contain `{node_ip}`; pin the node's relay with `--console-port` or the
port changes on the next deploy.

| Route | Notes |
|---|---|
| `POST /vms/:ns/:name/files/put`, `files/get` | Guest file transfer, up to 16 MiB. vsock agent first, base64 over guest exec as fallback. |
| `POST /vms/:ns/:name/diagnostics`, `GET/DELETE …/:token`, `GET …/:token/:file` | Incident bundle. `memory-dump` is Admin. Download needs Write. |
| `POST /vms/:ns/:name/freeze`, `thaw` (Admin), `GET frozen` | Host cgroup freeze: suspends the whole VMM process, so the VM and QMP stop responding until `thaw`. **Not** a filesystem freeze and no help to a snapshot. |
| `POST /vms/:ns/:name/quiesced-snapshot` | Disk snapshot with a guest-agent filesystem freeze requested from Kairon. See [Quiesced snapshots](#quiesced-snapshots). |
| `GET /vms/:ns/:name/pressure`, `cpuset` | Guest PSI and pinned CPUs. |
| `GET /vms/:ns/:name/network/{effective,stats,flows,drop-reasons,drops}` | eBPF view; `stats`/`flows` 502 when the map is not pinned for the VM. |
| `POST/GET /vms/:ns/:name/network/capture`, `GET …/capture/:token` | pcap capture (Write). |
| `POST /vms/:ns/:name/egress-check` | Would this guest reach a host. Vault credentials in the reply are redacted. |
| `GET /vms/:ns/:name/runtime-capabilities` | Node-level capabilities. |
| `GET /vms/:ns/:name/tunnel?port=N` | TCP-over-WebSocket (ws ticket auth, Write). |
| `POST /vms/:ns/:name/fork/plan` | Dry run of a fork: refusals and predicted cost. Body fields: `count` (1–32), `name_prefix`, `identity`, `network`, `parallelism`, `commands`. |
| `GET /vms/:ns/:name/runtime-events` | FluxVM lifecycle log for the VM (`since`, `event`, `limit`). `GET …/events` is the Kubernetes events route. |
| `GET /nodes/:name/runtime/memory` | Host memory and PSI. |
| `GET /nodes/:name/branches`, `…/branches/:a/diff/:b`, `POST …/branches/:id/start-plan` | FluxVM branches (read and dry run). |
| `POST /nodes/:name/branches/:id/start`, `DELETE …/branches/:id` (Admin) | Start VMs from a saved branch (same body as fork) or delete it. |
| `GET /nodes/:name/runtime/topology`, `…/runtime/pressure` | Host NUMA/CPU topology and PSI. |
| `GET /nodes/:name/egress-nftables` | `{"snippet": …}` — the nftables redirect rules FluxVM expects on the host. |
| `GET /nodes/:name/sandbox-templates` | Prebaked sandbox templates the node starts in under a second. |
| `GET /vms/:ns/:name/runtime-events/stream` | Live FluxVM events as server-sent events. Veyron's 30 s HTTP timeout still applies, so clients (`EventSource`) reconnect about every 30 s. |
| `GET/POST /agent-sessions/:ns/:name/ops/*rest` | Allow-listed AgentSession verbs: exec, checkpoint, restore, rewind, fork, promote, events, artifacts, trajectory, preview(s), jobs, git, approvals, grants, probe. `approvals`/`grants`/`promote` are Admin. Binary and credential verbs (screenshot, pty, tokens, ssh) are not relayed. |

The relay routes for fork plan, host memory, events and branches exist from kairon
`feat/relay-flux-routes` (`internal/consoleproxy/flux_ext.go`); older kairon-node builds
answer 404, which Veyron reports as 502.

## Through the Machine CRDs

| Route | Notes |
|---|---|
| `GET/PUT /vms/:ns/:name/lifecycle` | `idleAction` (Pause, Hibernate, Halt, Stop, Delete), `idleTimeoutSeconds`, `maxLifetimeSeconds`, `wakeOnConnect`. `{}` clears. |
| `GET/PUT /vms/:ns/:name/placement` | Affinity, anti-affinity, preferred variants, spread, tolerations. Admission-webhook denials return 422. |
| `GET/PUT/DELETE /vms/:ns/:name/network-policy` | `MachineNetworkPolicy` `<vm>-netpol`. Unknown fields are refused. A policy still being removed reads as 404 and a `PUT` answers 409. |
| `POST /vms/:ns/:name/migrate` | Extra body fields: `mode`, `bandwidth_mbps`, `max_downtime_ms`, `multifd_channels`, `fallback_to_cold`, `migration_network`, `adaptive`. |
| `POST /vms/:ns/:name/migrations/:mig/recovery` (Admin) | `action`, `acknowledged_diagnosis`, `reason` — resolves a migration stuck at an ambiguous commit point. |
| `GET /kairon/advice/migrations` | Migration advisor: running VMs to move off nodes whose PSI or free memory is over threshold (CPU 25 %, memory 10 %, IO 30 % stalled, or under 10 % memory free), target chosen by free memory with headroom, at most 3 VMs per node, passthrough VMs excluded. Advice only; each entry carries the `migrate` body. |
| `POST /kairon/fleet/:kind`, `DELETE /kairon/fleet/:kind/:ns/:name` (Admin) | Create or delete a fleet object (`ha-profiles`, `balance-policies`, `autoscalers`, `recovery-plans`, `backup-groups`, `import-plans`, `template-versions`, `template-claims`, `virtual-networks`, `network-claims`). Body `{name, namespace, spec}`; Kairon's admission webhook validates the spec (422 with its message). Usage ledgers, node-fence requests and action approvals are read-only here: approvals need Kairon's authenticated flow. |
| `GET /vms/:ns/:name/screenshot[?max_width=]`, `POST /vms/:ns/:name/input` (Admin) | PNG of a running **Mac (`vz`)** VM's display with `x-fluxvm-screen-*` headers, and keyboard/mouse input (`{"action":"click","x":..,"y":..}` or `{"actions":[...]}`, up to 100). Other backends answer 502. FluxVM has no display-resize or USB endpoints, so those are not offered. |
| `GET /sandbox-templates` | Prebaked sandbox templates per Kairon-capable node (`templates` is the union). `POST /sandboxes` takes `template`; the sandbox then runs on FluxVM's `flux-vm` backend with the vsock agent, and exec/files use it. |
| `GET /kairon/:kind?namespace=` | Read-only: `claims`, `quotas`, `disruption-budgets`, `migration-policies`, `backup-policies`, `protection-plans`, `accelerator-profiles`, `node-topologies` (core group `kairon.zyvor.dev`; the last two are cluster-scoped) and the fleet group `fleet.kairon.zyvor.dev/v1alpha1`: `virtual-networks`, `network-claims`, `balance-policies`, `autoscalers`, `recovery-plans`, `ha-profiles`, `backup-groups`, `import-plans`, `template-versions`, `template-claims`, `usage-ledgers`, `node-fence-requests`, `action-approvals`. |
| `POST/GET /containers`, `GET/DELETE /containers/:ns/:name` | OCI container Machines (`spec.sandbox.oci`). On a **macOS** node the image runs in its own lightweight VM (the default; selector `kubernetes.io/os=darwin` unless `node_selector` says otherwise). On a **Linux** node it runs as a native FluxVM container with `runtime: container` (selector `linux`): it shares the node's kernel, so `trust` must be `dev` or `trusted`; there are no published ports, `health_check`, `max_restarts`, `allow_hosts` or `http_proxy_ports` (refused with a 422 that names the alternative), and `host_network: true` puts it on the node's own network. Needs a Kairon release whose Machine CRD has `spec.sandbox.oci.runtime/trust/hostNetwork`. No exec or files yet. Env names that look like credentials produce a warning: Machine objects are not secret. |

## Network access (per-VM egress)

A guest on QEMU user-mode (slirp) networking has no host-visible interface: its traffic is
re-originated by the VM's QEMU process, which FluxVM governs with an eBPF hook on the VM's
cgroup. That hook used to allow loopback only, so such a guest reached nothing at all — not the
package mirror, not Veyron (no guest agent, no exec/files). It is now policy-driven:
`spec.network.egress` on the Machine = `{mode, rules[]}`, `mode` one of `loopback` (default),
`allowlist`, `audit` (allow everything, record what an allow-list would refuse) or `open`; a rule is
`{cidr, proto: any|tcp|udp, port, note}`. IPv4 only. Because the kernel returns only the longest
matching prefix, a narrow rule inherits the ports of covering rules, and one network may carry at
most **4 distinct (proto, port)** after that; Veyron validates exactly like the node and answers 422
with the offending network.

**The Machine spec is the source of truth.** kairon-node reconciles it over FluxVM, so Veyron writes
by patching `spec.network.egress` (pinned to the `resourceVersion` it read; 409 on a concurrent edit)
and uses the relay only to read live state, observed flows and suggestions, and for node defaults.

**Cilium rewrites before the filter.** Socket LB turns a ClusterIP/NodePort destination into the
backend pod address first, so the filter sees `<pod ip>:5151`, not the node IP. Platform rules
therefore cover the pod network (`VEYRON_POD_CIDR`, else the pod's `POD_IP` /16, else `10.0.0.0/8`)
on the API port, plus the service IP (`VEYRON_API_CLUSTER_IP` / `VEYRON_API_SERVICE_HOST`), the node
NodePort and cluster DNS. `GET /egress/presets` returns them resolved for this cluster. `hostPort`
traffic to the node IP is not rewritten; guests use the NodePort.

| Route | |
|---|---|
| `GET /egress/presets[?template=]` | Isolated · Platform only · Platform + package mirrors (Ubuntu: Canonical archive and NTP ranges; others: public web ports and NTP, since their mirrors sit on CDNs) · Web access (public addresses on 80/443 + DNS + NTP, private ranges stay closed) · Private networks · Learn mode (audit) · Open. Each has `risk`, `mode`, resolved `rules`, `needs`. |
| `GET /vms/:ns/:name/egress` | Policy, what the node enforces (`programmed`), observed refused flows, `problems[]` with ready-made `fix` (blocked guest agent, drift, not enforced, open), pending timed `grant`. |
| `PUT /vms/:ns/:name/egress` (Admin) | `{preset?, mode?, rules?, expires_in?}`. A preset plus `rules` adds to it; `rules` alone replaces. `expires_in` (`30m`, `2h`, `1d`) records a ConfigMap `veyron.io/type=egress-grant` and the scheduler tick restores the previous policy. |
| `DELETE /vms/:ns/:name/egress` (Admin), `DELETE …/egress/grant` (Admin) | Follow the node default again; end a timed change now. |
| `GET …/egress/observed`, `POST …/egress/suggest` (Write) | Destinations refused (or, in audit mode, that would be); the rules that would allow them, with a validated preview of the merged policy. Applying is a `PUT` with the rules you accept. |
| `GET/POST …/egress/explain` | `{host, port, proto}` → per-address verdict, the allowing rule, or the single rule that would fix it. |
| `GET /egress/overview[?live=true]`, `POST /egress/apply` (Admin) | Fleet counts by mode; apply a preset/rules to a `selector` (`namespaces`, `names`, `labels`, or `all`). **Dry run by default**, at most 500 VMs. |
| `GET/PUT /nodes/:name/egress-defaults[?apply_running=true]` (Admin) | The node default for VMs without a policy of their own. |

**Forgotten Learn and Open policies.** A VM left in Learn mode or Open mode longer than `VEYRON_EGRESS_LEARN_MAX_DAYS` (default 7) / `VEYRON_EGRESS_OPEN_MAX_DAYS` (default 14) raises the warning alert `EgressPolicyStale`, which shows on the Alerts page and is delivered to the notification channels like any alert (see `docs/alerting.md`). Every policy write by Veyron stamps the annotation `veyron.io/egress-changed-at`; a Machine without it is dated from its creation and reported as "at least" that old.

**Suggest from observed traffic (console).** The VM's network view has a "Suggest from observed traffic" button. It calls
`POST …/egress/suggest` and `GET …/egress/observed` (read-only) and shows the proposed rules as a table: a checkbox and an editable note per
rule, what each rule allows and what stays refused if unticked, and the diff against the current policy (mode change, rules kept, rules added,
platform rules added so the guest agent stays reachable). Loopback rules and rules the policy already has are dropped. Rules wider than /16
(for example `0.0.0.0/0`) are flagged and start unticked. Nothing is applied until the administrator clicks Apply and confirms; applying is the
existing `PUT …/egress` with `mode: allowlist`, and the confirmation says when that switches the mode. No traffic, a stopped VM or an unreachable
relay is reported as such, never as an empty suggestion. Caveat: a suggestion copies what the VM did, so a compromised VM's behaviour is baked in;
review each row. Port merging and the 4-port folded-prefix limit stay in the node and `kairon/egress.rs` validation (the `PUT` rejects a policy
that breaks them); the console does not re-implement them.

`POST /vms` takes `network_access: {preset, mode, rules}`. Without it, a **Linux** VM on **user-mode**
networking gets the default preset (`platform-packages`, so the agent connects out of the box):
namespace annotation `veyron.io/default-egress-preset`, else `VEYRON_VM_DEFAULT_EGRESS_PRESET`
(`none` = inherit the node default). Bridged guests, Windows, ISO installs and VMs of unknown origin
are left to the node. Sandboxes get `platform-packages` (with internet) or `platform`
(`VEYRON_SANDBOX_EGRESS_PRESET` overrides). Every change goes through the mutating-request audit
trail. Needs FluxVM `bbd5fc38`+ and a kairon-node that reconciles the field; older nodes answer 404/502
on the live reads, which Veyron reports as "update FluxVM" instead of failing.

## Defaults

New VMs get a `spec.lifecycle` from the namespace annotations `veyron.io/default-idle-seconds`,
`veyron.io/default-idle-action` and `veyron.io/default-max-lifetime-seconds`, else from
`VEYRON_VM_DEFAULT_IDLE_SECS`, `VEYRON_VM_DEFAULT_IDLE_ACTION` and
`VEYRON_VM_DEFAULT_MAX_LIFETIME_SECS` (minimum 60 s; an idle timeout alone pauses, which is
reversible). A lifecycle set on the VM itself always wins.

## AI tools

Read: `vm_runtime_events`, `vm_pressure`, `vm_network_drops`, `vm_lifecycle`,
`vm_network_policy`, `vm_egress`, `egress_explain`, `egress_overview`, `node_runtime_memory`,
`migration_advice`, `kairon_resources`. Proposal-only changes: `set_vm_lifecycle`,
`set_vm_network_policy`, `set_vm_egress` (Admin), `quiesced_snapshot_vm`. They are also served over
`POST /mcp` with the same role filtering.

## Securing the relay

The kairon-node console relay (default `:8090`, or whatever `--console-port` pins) serves guest
exec, files, console and the TCP tunnel behind a single bearer token, and listens on every
interface. Close it to the outside on every node:

```bash
sudo scripts/cluster/restrict-kairon-relay.sh --port 22230            # Cilium pods (10.0.0.0/8)
sudo scripts/cluster/restrict-kairon-relay.sh --port 22230 --allow 10.42.0.0/16   # flannel k3s
sudo scripts/cluster/restrict-kairon-relay.sh --port 22230 --remove   # undo
```

It installs an `iptables`/`ip6tables` chain `KAIRON_RELAY` that accepts loopback, the node's own
address (Veyron's pod reaches the relay at `https://{node_ip}:PORT`) and the `--allow` ranges, drops
the rest, and a oneshot `kairon-relay-firewall.service` that restores it at boot. Verify from
outside the cluster (`nc -z NODE PORT` should time out) and through Veyron
(`GET /api/v1/nodes/NODE/runtime/memory` should still return 200). A node whose relay port was found open to the internet should also rotate
`KAIRON_NODE_CONSOLE_TOKEN`.

## Drills

`scripts/nightly-kairon-drill.sh HOST` runs the full E2E and exits non-zero on failure, posting a
summary to `VEYRON_DRILL_WEBHOOK` when set. Run it from cron or CI.

## Not covered

Display resize and USB listing do not exist in FluxVM. `kaironctl mcp serve` is stdio-only and is not bridged: spawning a configured command inside the API pod would let anyone who can edit the MCP server list run code there; run it beside `veyron mcp` in your MCP client instead, or use Veyron's own `POST /mcp` tools. FluxVM
per-VM disk throttles and balloon are managed through the Machine spec (`appliedDiskThrottles`),
not relayed.

## Testing

`scripts/test-vm-daily-ops-remote.sh HOST` covers all of the above on a live node. The guest
file, quiesced-snapshot and eBPF stats checks are skipped when the guest has no agent or the
map is not pinned. `cargo test` also builds the full router (`full_router_builds_without_overlapping_routes`):
axum panics on overlapping routes, which otherwise shows up only as a crash loop after deploy.

## Snapshots and restore on Kairon

Veyron picks the mechanism per Machine; the Snapshot button always either works or explains.

| Mechanism | Type in the console | Used when | Restore |
|---|---|---|---|
| `MachineSnapshot` (CSI) | Disk (CSI) | The Machine has a PVC-backed volume **and** the cluster has the VolumeSnapshot CRDs, the snapshot-controller, a snapshot-capable CSI driver and a VolumeSnapshotClass | Always a **new** Machine on new claims (`POST /snapshots/:ns/:name/restore` with optional `{"new_name": "..."}`); the original is untouched |
| FluxVM checkpoint (`savevm`) | Checkpoint (RAM+disk) | Everything else that is Running or Paused on QEMU or Cloud Hypervisor | **In place**: the Machine stops and starts from the checkpoint |

A checkpoint FluxVM reports with `has_memory: false` is labelled `Checkpoint (disk only)`. FluxVM's temporary `fluxvm-before-restore-*` tags are never listed, and Veyron refuses to create or restore one. A checkpoint restore is refused (`409`) while `spec.powerState` is
`Halted`, `Stopped` or `Hibernated`, because Kairon would power the restored guest off again.

- `POST /snapshots/:ns/:vm/create` (and `POST /snapshots`) never creates an object that cannot succeed. When
  neither mechanism works it answers `409` (change the Machine's state, for example start it) or `501`
  (this setup cannot do it, for example Firecracker without CSI) with the plain reason and the fix.
- `GET /snapshots` and `GET /snapshots/:ns/:vm` list both kinds with `kind` (`disk` | `vm-state`), `type`,
  `status`, `size`, `created` and, for a failed disk snapshot, `reason`.
- `GET /storage/snapshot-capabilities[?namespace=all|ns]` returns, for the cluster and per Machine,
  `csi_snapshots` and `checkpoints` as `{available, reason, missing[]}` (missing items: `VolumeSnapshot CRDs`,
  `snapshot-controller`, `CSI driver with snapshot support`, `VolumeSnapshotClass`,
  `Machine has no PVC-backed volume`), the StorageClasses with `snapshot_capable` (local-path is not; Longhorn,
  Ceph RBD/CephFS CSI, OpenEBS cStor/ZFS/LVM and csi-driver-host-path are), the chosen `mechanism`, and a `fix`
  with install commands as **text**. Veyron never installs anything.
- Health check `snapshots` ("Snapshots can be taken") shows the same status and fix text.
- Checkpoint records are ConfigMaps `veyron-ckpt-<tag>` owned by the Machine. When the kairon-node relay offers
  `GET /vm-snapshots/{id}` and `DELETE /vm-snapshots/{id}/{tag}` (zyvorai/zyvor-kairon PR 392), listing reads the
  live FluxVM tags and delete removes the tag on the node. On an older kairon-node, listing falls back to the
  records and delete removes the record only, with a note that the data stays until the Machine is deleted.
- Scheduled snapshots are Kairon-native `MachineSnapshotSchedule` objects, which only take disk snapshots.
  Creating a schedule for a Machine that could never succeed is refused (409) with the reason. Checkpoints cannot
  be scheduled; the schedules page says so.
- Create, restore and delete write an audit event (`snapshot.create`, `snapshot.restore`, `snapshot.delete`) to the
  SOC store with the caller as actor.
- Checkpoint names are 1-40 lowercase letters, digits and dashes.

### Slow checkpoints

Saving or restoring a checkpoint moves all guest memory and can take minutes, with the guest frozen. The checkpoint's
ConfigMap is written before the save and holds its state: `Saving`, `Restoring`, `Unconfirmed` (the node stopped
answering before it finished) or `Failed`. A checkpoint becomes `Ready` when the node's call succeeds or the node
lists its tag. Veyron stops waiting on a node after 35 minutes. If the Veyron pod restarts mid-save, the record stays
`Saving`, turns `Unconfirmed` after that limit, and becomes `Ready` once the node lists it.

## Quiesced snapshots

`POST /vms/:ns/:name/quiesced-snapshot` (optional `{"name": "..."}`), or `"app_consistent": true` on the two
snapshot create routes, creates a `MachineSnapshot` only when Kairon will ask the guest agent to freeze filesystems
(`guest-fsfreeze-freeze`) for it. It answers `409` with the reason, and creates nothing, when the Machine would get a
checkpoint instead of a disk snapshot, is not Running, has `spec.guestAgent.enabled` false, or the agent does not
answer; and with the ordinary snapshot refusal (`409`/`501`) when no snapshot is possible. Kairon's controller then
freezes, creates the volume snapshots and thaws. Veyron freezes nothing itself.

These requests also set `spec.requireQuiesce`, so Kairon fails the snapshot instead of taking a crash-consistent one
when the freeze is not confirmed. Ordinary disk snapshots and snapshot schedules do not set it and may fall back.

The reply and `GET /snapshots/:ns/:vm` carry `consistency`, read from the `MachineSnapshot` status:

| `consistency` | Meaning |
|---|---|
| `pending` | Not finished, and nothing recorded yet. |
| `failed` | Phase `Failed`; see `reason`. |
| `quiesced` | `status.consistency`: the freeze was confirmed before the volume snapshots were requested. |
| `crash-consistent` | `status.consistency`, or the status message, says so. |
| `unconfirmed` | Finished with nothing recorded. |

`status.consistency` and `spec.requireQuiesce` need Kairon with zyvor-kairon pull request 431 and its updated
`MachineSnapshot` CRD. An older CRD drops both: the reply then has `require_quiesce: false`, the snapshot may be
crash-consistent, and finished snapshots read `unconfirmed`. An updated CRD with an older controller keeps the field
but ignores it, so only `quiesced` is evidence of a freeze.

The console mentions Quiesced snapshot when the Machine would get a disk snapshot and has the guest agent enabled.
