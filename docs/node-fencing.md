# Manual node fencing

When a node is dead or cut off, its machines still show as running in the API, and they cannot be restarted elsewhere safely until the node is known to be down. Starting a second copy of a machine that is still running on a partitioned node is split-brain: two writers on one disk. This feature is the operator-driven way out: you say the node is off, and Veyron restarts its machines on other nodes in priority order. **It is never automatic.**

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Overview per node (Ready condition, time NotReady, machines, priority, could each restart elsewhere, local storage flagged) | built | unit tests with fixtures |
| Dry run: ordered plan, plan hash, protected machines last or excluded | built | unit tests with a fake cluster |
| Fence: plan hash, typed `FENCE <node>`, attestation, cordon, mark, release in priority order, resume after a restart, halt if the node returns | built | unit tests with a fake cluster and fake store; **not verified on hardware**: the demo cluster has one node |
| Unfence | built | unit tests |
| Release of a machine (Kairon's own fence primitive, see below) | built | the patches are the ones `kaironctl fence` makes; **not run against a real Kairon** |
| Checking that the node is really powered off | **not built** | Veyron cannot see power state; you attest it |
| Automatic fencing, BMC or Redfish power-off | **not built** | on purpose; Kairon has its own opt-in `MachineHAProfile` for that |
| Kairon liveness-lease cross-check, disruption budgets | **not built** | `kaironctl fence --liveness-lease-namespace` and `--stale-evacuation` check them; Veyron does not |

On a single-node cluster, fencing the only node is **refused** (`NO_OTHER_NODE`: "no other node to restart onto"). Nothing is changed.

## What Kairon offers

Kairon deliberately never reschedules machines off an unreachable node by itself. kairon-controller keeps a `NodeUnreachable` condition on each machine and stops there. The primitive that makes a machine placeable again is the one behind `kaironctl fence`: clear `spec.nodeName`, the `kairon.zyvor.dev/assigned-node` label and the `kairon.zyvor.dev/runtime-cleanup` finalizer, clear the runtime status, set a `Fenced` condition. Then the normal scheduler places the machine on another node. Veyron applies exactly that change through the Kubernetes API, one machine at a time, and only for a machine whose `NodeUnreachable` condition is `True` (Kairon's own gate; Veyron waits for kairon-controller to set it, up to 10 minutes, then marks the step failed).

Veyron does **not** set Kairon's `kairon.zyvor.dev/node-fenced` annotation. That one feeds kairon-controller's own `--stale-evacuation`, which would release opted-in machines without Veyron's ordering.

## Flow

1. **Look**: `GET /api/v1/fencing/nodes`. Per node: Ready status and reason, how long NotReady, cordoned or not, fence mark, and every machine on it with phase, restart priority, protected flag, and whether it could restart elsewhere (the same verdicts as the [failover check](failover-protection.md)). A machine on local storage is flagged and is never planned: its disk is on the dead node.
2. **Plan (dry run)**: `POST /api/v1/fencing/nodes/:node/plan` (Write role). Body `{ "exclude_protected": false }`. Returns the ordered restart plan and a `plan_hash`. Nothing changes. Refused (409) when the node reports Ready (`NODE_READY`) or when no other Ready, schedulable node exists (`NO_OTHER_NODE`).
3. **Fence**: `POST /api/v1/fencing/nodes/:node/fence` (Admin role):

```json
{ "plan_hash": "...", "confirm": "FENCE worker-3", "node_is_powered_off": true, "exclude_protected": false, "reason": "OPS-412, power cut at the PDU" }
```

   - `node_is_powered_off` must be `true` (400 `ATTESTATION_REQUIRED`), `confirm` must be exactly `FENCE <node>` (400 `CONFIRMATION_MISMATCH`), `plan_hash` is required (400 `PLAN_HASH_REQUIRED`) and must match a fresh plan (409 `PLAN_CHANGED`, with the new plan).
   - Only one fence per node at a time (409 `FENCE_ACTIVE`); a node that still carries `veyron.io/fenced-at` must be unfenced first (409 `ALREADY_FENCED`).
   - It records the fence, cordons the node, annotates it, then releases machines group by group.
4. **Watch**: `GET /api/v1/fencing/nodes/:node` (the record: steps, log) or the console page.
5. **Unfence**: `POST /api/v1/fencing/nodes/:node/unfence` (Admin) with `{ "confirm": "UNFENCE worker-3" }`. Clears the mark and uncordons the node if the fence cordoned it (a node that was already cordoned stays cordoned). Pending steps are cancelled. Machines already restarted stay where they are. Before the node boots again, make sure it cannot start old copies of them.

## Restart order

The annotation or label `veyron.io/restart-priority` on a machine is an integer, lower restarts first, default 100 (the annotation wins over the label; an unreadable value is the default, with a note in the plan). Machines labelled `veyron.io/protected=true` go after all others, or are left out with `exclude_protected`. Machines with the same priority (and protected flag) form a group and are released together. A group is released only when every machine of the previous group is running on another node, or after `VEYRON_FENCE_SETTLE_SECS` (default 300) when it is marked `stuck` and the next group proceeds anyway. Machines that are not running, pinned, tied to devices, on local storage, or that no other node can fit are listed under "not restarted" and left alone.

## What is marked and stored

- Node annotations `veyron.io/fenced-at` (RFC 3339) and `veyron.io/fenced-by` (the caller), and the node is cordoned.
- Progress is a ConfigMap `veyron-fence-<node>` (label `veyron.io/type=node-fence`) in the namespace veyron-api runs in. A worker advances it every 5 seconds (`VEYRON_FENCE_INTERVAL_SECS`, `0` turns it off), so a restarted veyron-api resumes. A release done just before a crash is adopted, not repeated. Run one veyron-api replica.
- If the node reports Ready again, or is replaced, the fence **halts**: no further machine is released, and an audit event and notification say so.
- Every step is a SOC audit event with action `node-fence-<step>` (`fence-started`, `node-cordoned`, `node-marked`, `machine-released`, `machine-placed`, `machine-stuck`, `machine-failed`, `fence-complete`, `fence-halted`, `unfence`). Start, stuck, failed, halted, complete and unfence also go to the [notification channels](alerting.md).

## CLI

State lives in the cluster, so pass `--namespace` (the namespace veyron-api runs in, usually `veyron-system`).

```
veyron --namespace veyron-system fence-status
veyron --namespace veyron-system fence-plan worker-3
veyron --namespace veyron-system fence-apply worker-3 --plan-hash <hash> --confirm 'FENCE worker-3' --node-is-powered-off
veyron --namespace veyron-system fence-status worker-3
veyron --namespace veyron-system unfence worker-3 --confirm 'UNFENCE worker-3'
```

## Console

Compute > Node fencing: a danger banner, one card per node, a dry-run button, then a confirmation dialog that asks for the typed text and the power-off attestation, then a second confirmation. Only an admin can fence or unfence. The page says "not verified on hardware".

## Permissions

No new RBAC: the manifests already grant `nodes` patch/update (cordon, maintenance) and everything in `kairon.zyvor.dev`, including `machines/status`, plus ConfigMaps.
