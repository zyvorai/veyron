<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# What the console can do

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

This page lists every state the console can show as failed, blocked or unavailable, and every
operation of the Veyron API, the `veyron` CLI and Kairon, against what the web console offers.

- **has UI**: the console does it.
- **safe to add, not built**: the existing permissions and backend allow it; nobody has built the screen.
- **owner decision**: needs a new cluster privilege or a host change, or lets a browser session do
  something whose misuse is serious. Not built on purpose.
- **not applicable**: probes, protocol endpoints, local CLI tooling, or something the console should not do.

The route table was produced by matching the server's routes against the console's calls; a path built
in an unusual way could be misfiled.

## Failed, blocked and unavailable states

| State | What the console offers | Left to a person |
|---|---|---|
| Failed or long-pending snapshot | explanation; take a checkpoint or retry (only when the capability check says it will work); start the machine first; delete the record | CSI snapshot add-ons (commands shown) |
| Failed or long-pending backup | back up again; snapshot instead; start; add S3 credentials (admin); delete | Kairon `node.cbtBackup.enabled`, node relay |
| Backup schedules not ready | add S3 credentials (admin) | Helm value for incremental backups (commands shown) |
| Snapshot schedule paused, legacy or failing | resume, run now, pause, delete, take a checkpoint | |
| Migration failed or cancelled | try again (confirm); no Cancel on a finished one | |
| Migration blocked | cancel the request, open hosts | add a node, shared storage |
| Migration needs recovery | explanation and commands only | attest the outcome with `kaironctl recover` |
| Machine in Error, Halted with a message, or waiting | power-cycle (confirm) or start; events; links for quota, capacity, space, image and relay causes | |
| FluxVM control socket missing | Overview, bell and machine page show it; power-cycle (confirm says the guest gets no clean shutdown); Pause, Migrate, Snapshot, Fork, Capture, Eject, resize, hot-plug, checkpoint restore, backup and schedule runs are off, and failed-state panels offer the power cycle instead; how to reach the guest first | `RuntimeDirectoryPreserve=yes` in `fluxvm.service`. Read from the Machine condition `RuntimeControllable=False` (`ControlSocketMissing`), which needs kairon-node with zyvor-kairon pull request 430; without it, only a failed runtime-config apply or an operation error shows it. Other FluxVM errors (`RuntimeError`) are flagged the same way |
| Restart or cold resize failed | the reason, and start | |
| Resize or hot-plug refused | resize with a restart | |
| Guest agent missing | start if stopped; open YAML and access | install the agent in the guest |
| Failed disk image import | retry (confirm), delete (confirm) | fix the source address or digest |
| Failed image capture | delete the row (admin); capture again from the machine | |
| Host cordoned, not ready or under pressure | uncordon (admin, confirm); Maintenance | repair the node |
| Volume claim pending | explanation, events | storage class |
| Alert | what it usually means; open the related page; Resolve hides it until it fires again | |
| Incident | open the machine, reports, health checks | |
| Egress policy problems | Fix buttons on Network access (already there) | |
| Health check failures | Fix buttons on Health (already there) | host checks show commands |
| Atlas, Netra, Paqtra, Gryvia, Prometheus, SIEM, Velero not set up | exact commands on the page | installing or pointing at them |
| Clone refused for a machine with volumes | open Protection to snapshot it | |

Not covered by a remedy, and shown only as the server's own message: failed pods (logs and delete
exist), failed Velero backups, failed sandboxes and agent sessions, self-healing and workflow runs,
and SOC detections (acknowledge exists).

## Owner decisions

None of these are done by the console, and this change grants it no new privilege.

| Remedy | What it would need | Trade-off |
|---|---|---|
| Install CSI snapshot CRDs, controller and VolumeSnapshotClass | cluster-wide CRD, ClusterRole and Deployment writes | a stolen admin session could install any workload in the cluster |
| Change Helm values (Kairon incremental backup, integration addresses) | Helm release access, in practice cluster-admin | same, plus Veyron could widen its own rights |
| Label or taint nodes | node patch beyond cordon | labels steer where workloads run; a wrong label places guests on unfit hosts |
| Host fixes (`fluxvm.service`, image-cache owner, packages, disk cleanup) | root on the node or a privileged DaemonSet | the console becomes a path to root on every node |
| Migration recovery attestation in the UI | no new privilege | a wrong click can run one guest on two nodes and corrupt its disk |
| Run commands or write files in guests | no new privilege | a browser session becomes a shell in every guest |
| Packet capture, node egress defaults | no new privilege | reads guest traffic, or cuts a node's guests off |
| Generic Kairon fleet writes | no new privilege | bypasses the checks the specific screens make |

Already used and worth knowing: "Add S3 credentials" creates a Secret with the role's existing
`secrets` rights. It is admin only, creates new Secrets only, labels them for Kairon and never reads
them back.

## `veyron` CLI verbs

| Verbs | Status | Notes |
|---|---|---|
| create, list, get, delete, start, stop, restart, pause, unpause, status, resize, hotplug, clone | has UI | |
| volume-add, volume-remove, cordon, uncordon, nodes-list, pods-list, ssh, logs, search | has UI | SSH is exposed as a service or forwarded port; the console has VNC |
| templates, catalog, template, deploy, wizard, validate, generate | has UI | the New dialog and the YAML tab |
| snapshot create/list/get/delete/restore | has UI | |
| backup create/list/get/delete/restore, schedules, schedule-create | has UI | `backup verify`: safe to add, not built |
| migrate, migration status/list, evacuate-node, evacuate-status | has UI | Migrations and Maintenance |
| restore-preview, restore-start, restore-status, restore-abort | has UI | Storage and network > Guided restore; mock-only, see [guided restore](guided-restore.md) |
| discovery-source-list, discovery-source-add, discovery-source-delete, discovery-source-test, discovery-scan, discovery-plan, discovery-migrate, discovery-migrate-status, discovery-migrate-abort, discovery-migrate-resume | has UI | Compute > VM discovery (Admin); fake-tested only, see [multi-hypervisor discovery](multi-hypervisor-discovery.md) |
| migrate-batch-plan, migrate-batch-run, migrate-batch-status, migrate-batch-abort | has UI | Batch migration; mock-only, see [batch migration](migrate-batch.md) |
| remediation-status, remediation-rules, remediation-dryrun, remediation-enable, remediation-kill | has UI | Operations > Remediation; mock-only, see [remediation](remediation.md) |
| fence-status, fence-plan, fence-apply, unfence | has UI | Node fencing; mock-only, see [node fencing](node-fencing.md) |
| change-request, change-list, change-approve, change-reject, change-cancel, change-execute | has UI | Operations > Change approvals; `change-execute` is a dry run unless `--run --confirm 'EXECUTE <id>'`; the CLI actor is `cli:<user>`; mock-only, see [change approvals](change-approvals.md) |
| window-list, window-create, window-delete, window-check, window-policy | has UI | Operations > Maintenance windows; policy is advisory unless `window-policy enforce`; mock-only, see [change approvals](change-approvals.md) |
| health, monitor, metrics, alerts, insights, recommendations, trends, capacity, placement, troubleshoot, doctor | has UI (read) | alert rules are stored in the cluster (CLI/API) but not evaluated; channels: see [alerting](alerting.md) |
| cost, budget, security, compliance, audit, quotas, users, auth-user, roles | has UI | |
| api key list/create/delete | has UI | added here, on Users and roles |
| lease-set/show/extend/clear, machine-health | has UI | Compute > Machine leases and Operations > Machine health; see [machine leases and health](machine-leases-health.md) |
| patch-status, patch-check, patch-plan, upgrade-check | has UI | Operations > Patch Center (Inventory, Plan, Upgrade pre-check); plan-only, apply answers 501; not verified on hardware; see [Patch Center](patch-center.md) |
| content-keys, content-key-add/remove, content-verify, content-import, content-drafts, content-draft-delete/promote, git-source-*, blueprints, blueprint, blueprint-create/edit/delete/validate, blueprint-applies, blueprint-rollback, template-list/show/create/delete, profiles, profile, profile-create/edit/delete/import-local, content-export, bundle-keygen, bundle-sign, deploy | has UI | Compute > Content library; signed bundles and git files are imported as drafts only, `deploy` is a dry run unless `--apply --plan-hash --confirm`; tested with fakes, not verified on a live cluster; see [Content library](content-library.md) |
| compliance-run, compliance-report, compliance-waive, compliance-frameworks | has UI | Security > Compliance frameworks; `compliance-waive` shows what it would do unless `--apply`; see [Compliance frameworks](compliance-frameworks.md) |
| sla-report, sla-targets, sla-target-set, status-page-show/apply/preview/publish/unpublish/override/override-clear | has UI | Operations > SLA and Operations > Status page; publishing needs the plan hash and the page title typed in full; see [SLA and status page](sla-status.md) |
| dr-plan-list/show/create/update/delete, dr-readiness, dr-test, dr-runs, dr-runbook | has UI | Storage and network > DR plans; `dr-test` is a dry run unless `--apply --confirm <plan>`; failover and failback are plan-only; see [DR plans](dr-plans.md) |
| mgroup-list/show/create/update/delete/run, machine-compare | has UI | Compute > Machine groups; `mgroup-run` is a dry run unless `--apply`; see [machine groups](machine-groups.md) |
| tenants-*, groups-*, users-*, roles-*, automation-*, workflow-*, quotas-delete | has UI | Security, Tenants and groups; kept in the cluster, not on the CLI host. Roles are the three the server enforces (no custom roles); automation and workflows are plan-only (stored, never executed: `…-run` fails and the API answers 501) |
| migrate-local-state | not applicable | one-time: uploads tenants, groups and rules from `~/.local/share/veyron`, renames those files, lists what the server cannot hold |
| webhooks, schedule-* | safe to add, not built | some are read-only in the console; `schedule-*` fails and points at the real snapshot, backup and power schedules |
| run-strategy, recovery-plan, recovery-execute, blueprint, profile | safe to add, not built | |
| ai, mcp | has UI | assistant, proposals and MCP servers |
| gitops export/diff/status | has UI (export and status) | |
| vrvm, vrbp, vrpol, vrin, vract | has UI (list) | editors: safe to add, not built |
| clusters | has UI (list) | switching: safe to add, not built |
| disk usage/health/expand | has UI | `disk script`: not applicable |
| network | has UI | Network access and networks |
| init, config, completions, tui, api serve/status/routes/spec, preflight, diff, batch, export, list-json, info, logs query/stats/patterns, events, resources | not applicable | local tooling, or covered by the pages above |

## Kairon

`kaironctl` verbs and CRDs against the console.

| Kairon feature | Status | Notes |
|---|---|---|
| Machines: create, start, stop, halt, pause, resume, restart, delete, edit | has UI | |
| soft-reboot, hibernate, freeze, unfreeze | safe to add, not built | needs an API route for soft-reboot and hibernate first |
| console, vnc, expose, port-forward, ssh | has UI | VNC and expose; port-forward and scp are CLI tools |
| guest, credentials, access | has UI (guest status and actions) | injecting credentials: owner decision |
| snapshot, MachineSnapshot, MachineSnapshotSchedule, checkpoints | has UI | including Resume for a paused schedule |
| MachineSnapshotRestore, restore | has UI | |
| backup, MachineBackup, MachineBackupRestore, MachineBackupPolicy | has UI | |
| MachineExport, export, memory-dump | safe to add, not built | no Veyron API route yet; a memory dump contains guest secrets, so decide who may take one |
| migrate, cancel-migration, evacuate, MachineMigration | has UI | |
| fence (node) | has UI | Node fencing; operator attestation and typed confirmation, mock-only, see [node fencing](node-fencing.md) |
| recover | owner decision | split-brain risk |
| MigrationPolicy, MachineDisruptionBudget, MachineProtectionPlan, drs, dr | safe to add, not built | no Veyron write route |
| MachineImage, image, import | has UI | failed imports: added here |
| MachineInstanceType | has UI | added here, on Templates |
| MachineClusterInstanceType, MachinePreference, MachineClusterPreference | safe to add, not built | cluster-scoped ones need new RBAC if not already granted |
| MachineSet, MachinePool, MachineClaim, scale | safe to add, not built | MachineSet list and scale have UI; autoscaling MachineSets and Machines: see [autoscaler](autoscaler.md) |
| fork | has UI | the list of forks is added here |
| volumes, disk, cdrom (eject) | has UI | attaching new media: not supported by the backend |
| nic, mac, MacNetwork, VirtualNetwork, NetworkSecurityGroup | partly: networks and per-VM access | the rest safe to add, not built |
| MachineNetworkPolicy | has UI | Network access |
| MachineQuota | has UI (read) | namespace ResourceQuotas are editable |
| MachineAcceleratorProfile, permitted-devices, NodeTopology | partly (GPU page, read) | editing: owner decision (host devices) |
| AgentSession, agent, session, approve | safe to add, not built | API routes exist |
| node, adm, install, uninstall, upgrade, rollback, history, sysdump, selftest, connectivity | not applicable | cluster administration; Veyron has no rights to do these |
| guestfs | owner decision | reads and writes guest disks |
| get, describe, events, logs, top, wait, explain, doctor, preflight, status, version, completion, config, new, open, ui, objectgraph, trigger, changeplan, rehearsal, incident, diagnose, audit, runtime, mcp, container, fleet | not applicable or covered by the read pages | |

## API routes
520 method and path pairs: 285 have UI, 122 are safe to add and not built, 18 wait for an owner decision, 95 do not apply. Paths are under `/api/v1` unless they are probes or protocol endpoints.

### api
| Route | Status | Why |
|---|---|---|
| GET `/api/openapi.json` | not applicable | machine endpoint, probe or protocol |

### /
| Route | Status | Why |
|---|---|---|
| GET `/` | not applicable | machine endpoint, probe or protocol |

### activity
| Route | Status | Why |
|---|---|---|
| GET `/activity` | safe to add, not built | read-only; not shown |

### agent-sessions
| Route | Status | Why |
|---|---|---|
| GET `/agent-sessions` | safe to add, not built | needs a page of its own (create, watch, delete) |
| POST `/agent-sessions/:ns` | safe to add, not built | needs a page of its own (create, watch, delete) |
| DELETE `/agent-sessions/:ns/:name` | safe to add, not built | needs a page of its own (create, watch, delete) |
| GET `/agent-sessions/:ns/:name` | safe to add, not built | needs a page of its own (create, watch, delete) |
| GET `/agent-sessions/:ns/:name/ops/*rest` | safe to add, not built | needs a page of its own (create, watch, delete) |
| POST `/agent-sessions/:ns/:name/ops/*rest` | safe to add, not built | needs a page of its own (create, watch, delete) |

### ai
Has UI: POST `/ai/chat/stream`, GET `/ai/forecast`, POST `/ai/intent/vm`, GET `/ai/investigations`, POST `/ai/investigations/run`, GET `/ai/mcp-servers`, PUT `/ai/mcp-servers`, GET `/ai/models`, POST `/ai/models`, DELETE `/ai/models/:ns/:name`, POST `/ai/policies/draft`, POST `/ai/policies/preview`, GET `/ai/proposals/:id`, POST `/ai/proposals/:id/approve`, POST `/ai/proposals/:id/reject`, POST `/ai/search`, GET `/ai/settings/llm`, PUT `/ai/settings/llm`, GET `/ai/status`, GET `/ai/tools`.

| Route | Status | Why |
|---|---|---|
| POST `/ai/chat` | not applicable | the assistant uses the copilot route; tool calls go through proposals |
| POST `/ai/mcp-servers/:server/call` | not applicable | the assistant uses the copilot route; tool calls go through proposals |
| GET `/ai/proposals` | safe to add, not built | read-only; not shown |

### alerts
Has UI: GET `/alerts`, PUT `/alerts/:id/resolve`.

| Route | Status | Why |
|---|---|---|
| POST `/alerts` | safe to add, not built | a rule editor: rules are stored but nothing evaluates a metric against them yet |
| GET `/alert-rules` | safe to add, not built | read-only; the CLI (`alerts-list`) shows them |
| DELETE `/alert-rules/:name` | safe to add, not built | rules are not evaluated, so there is little to manage |

### notification-channels
Has UI (Security > Notification channels, admin): GET `/notification-channels`, POST `/notification-channels`, PUT `/notification-channels/:name` (enable/disable), DELETE `/notification-channels/:name`, POST `/notification-channels/:name/test`. Verification level: unit tests and a mocked cluster; see [alerting](alerting.md).

### balancer
Has UI (Infrastructure > Balancer; changing settings and applying a move are admin): GET `/balancer/status`, GET `/balancer/suggestions`, POST `/balancer/suggestions/:id/apply`, POST `/balancer/settings`. Verification level: logic verified with fixtures, not on a multi-node cluster; see [balancer](balancer.md).

### atlas
Has UI: GET `/atlas/snapshots`, DELETE `/atlas/snapshots/:id`, POST `/atlas/snapshots/:id/clone`, POST `/atlas/snapshots/:id/restore`, GET `/atlas/status`, POST `/atlas/vms/:ns/:name/ceph-snapshot`, GET `/atlas/volumes`.

| Route | Status | Why |
|---|---|---|
| GET `/atlas/backends` | safe to add, not built | read-only; not shown |
| GET `/atlas/backups` | safe to add, not built | read-only; not shown |
| GET `/atlas/buckets` | safe to add, not built | read-only; not shown |
| GET `/atlas/jobs/:id` | safe to add, not built | read-only; not shown |
| POST `/atlas/vms/:ns/:name/ceph-backup` | safe to add, not built | Atlas actions; Ceph snapshot of a machine is already on its Ops tab |
| GET `/atlas/vms/:ns/:name/volumes` | safe to add, not built | read-only; not shown |
| POST `/atlas/volumes/:id/backup` | safe to add, not built | Atlas actions; Ceph snapshot of a machine is already on its Ops tab |
| POST `/atlas/volumes/:id/snapshot` | safe to add, not built | Atlas actions; Ceph snapshot of a machine is already on its Ops tab |

### audit
Has UI: GET `/audit/trail`.

| Route | Status | Why |
|---|---|---|
| GET `/audit/stats` | safe to add, not built | read-only; not shown |

### auth
Has UI: GET `/auth/api-keys`, POST `/auth/api-keys`, DELETE `/auth/api-keys/:id`, POST `/auth/login`, GET `/auth/users`, POST `/auth/users`, DELETE `/auth/users/:username`, POST `/auth/users/:username/password`.

| Route | Status | Why |
|---|---|---|
| GET `/auth/oidc/config` | not applicable | called by other software (sign-in, node, collector, CLI) |
| POST `/auth/oidc/token` | not applicable | called by other software (sign-in, node, collector, CLI) |

### autoscaler
| Route | Status | Why |
|---|---|---|
Has UI (Compute > VM autoscaler; writes are admin): GET `/autoscaler/status`, GET `/autoscaler/policies`, POST `/autoscaler/policies`, PUT `/autoscaler/policies/:name` (mode switch), DELETE `/autoscaler/policies/:name`, GET `/autoscaler/policies/:name/evaluate`, POST `/autoscaler/policies/:name/pause`, GET `/autoscaler/history`. Verification level: unit tests with a fake utilisation source and a mocked cluster; see [autoscaler](autoscaler.md).

| Route | Status | Why |
|---|---|---|
| GET `/autoscaler/policies/:name` | safe to add, not built | the list already carries every field; `veyron autoscale-show` shows one |

### backup-schedules
Has UI: GET `/backup-schedules`, POST `/backup-schedules`, DELETE `/backup-schedules/:ns/:name`, POST `/backup-schedules/credentials`.

### backups
Has UI: GET `/backups`, POST `/backups`, DELETE `/backups/:id`, POST `/backups/:id/restore`.

### capacity
Has UI: GET `/capacity/headroom`.

### failover
Has UI (Compute > Failover check, with a "What if?" form): GET `/failover/headroom`, POST `/capacity/what-if` (read-only simulation, ReadOnly role). Verification level: unit tests with fixtures, not run on a multi-node cluster; see [failover-protection](failover-protection.md).

### timeline
Has UI (Infrastructure > Time Machine): GET `/timeline/frames`, GET `/timeline/at`, GET `/timeline/diff`, GET `/timeline/machines/:ns/:name`. Verification level: unit tests with an in-memory store and fake clock; the Kubernetes reads and ConfigMap writes were not run against a live cluster; see [timeline](timeline.md).
### change-requests
Has UI (Operations > Change approvals): GET `/change-requests[?status=]`, GET `/change-requests/actions` (supported and not implemented actions), GET `/change-requests/:id`, POST `/change-requests` (write; `vm.stop`, `vm.delete`, `vm.migrate`, others answer 501), POST `/change-requests/:id/approve|reject` (admin, never the requester), POST `/change-requests/:id/cancel` (requester or admin), POST `/change-requests/:id/execute` (admin; a dry run unless `dryRun:false` and `confirm` set to `EXECUTE <id>`). Verification level: unit tests with a fake cluster and a role matrix test; **not verified on hardware**. See [change approvals](change-approvals.md).

### maintenance-windows
Has UI (Operations > Maintenance windows): GET `/maintenance-windows`, GET `/maintenance-windows/check`, GET `/maintenance-windows/:name`, GET and PUT (admin) `/maintenance-windows/policy` (advisory or enforce), POST (admin) `/maintenance-windows`, PUT and DELETE (admin) `/maintenance-windows/:name`. In enforce mode stop, delete, migrate, batch migration, restore start and fence answer 409 outside a window (middleware). Verification level: unit tests, **not verified on hardware**. See [change approvals](change-approvals.md).

### fencing
Has UI (Compute > Node fencing): GET `/fencing/nodes`, GET `/fencing/nodes/:node`, POST `/fencing/nodes/:node/plan`, POST `/fencing/nodes/:node/fence` (typed `FENCE <node>`, plan hash and power-off attestation), POST `/fencing/nodes/:node/unfence`. Verification level: unit tests with a fake cluster, **not verified on hardware**; see [node fencing](node-fencing.md).

### remediation
Has UI (Operations > Remediation): GET `/remediation/status`, `/remediation/decisions`, `/remediation/rules[/:name]`, POST `/remediation/dryrun`, POST `/remediation/kill`, POST `/remediation/enable` (live needs typed `ENABLE REMEDIATION`), PUT `/remediation/config`, PUT and DELETE `/remediation/rules/:name`. Verification level: unit tests with a fake cluster and a fake clock, **not verified on hardware**; see [remediation](remediation.md).

### reports
Has UI (Storage and network > Protection report, with CSV and JSON export): GET `/reports/protection`. Verification level: unit tests with fixtures; see [failover-protection](failover-protection.md).

### catalog
Has UI: GET `/catalog/status`, POST `/catalog/sync`.

### discovery
Has UI: GET `/discovery/sources`, POST `/discovery/sources`, DELETE `/discovery/sources/:name`, POST `/discovery/sources/:name/test`, POST `/discovery/scan`, POST `/discovery/plan`, POST `/discovery/migrate`, GET `/discovery/jobs`, GET `/discovery/migrate/:id`, POST `/discovery/migrate/:id/abort`, POST `/discovery/migrate/:id/resume` (Compute > VM discovery, with a job panel). All Admin. Verification level: unit tests with fake transports, **not verified against a real vCenter, Proxmox or Hyper-V**; see [multi-hypervisor discovery](multi-hypervisor-discovery.md).

### chaos
| Route | Status | Why |
|---|---|---|
| GET `/chaos/experiments` | not applicable | read-only list; no experiments are run by Veyron |

### cilium
Has UI: GET `/cilium/flows`, GET `/cilium/policies`, GET `/cilium/status`.

### clusters
Has UI: GET `/clusters`.

| Route | Status | Why |
|---|---|---|
| POST `/clusters/:name/activate` | safe to add, not built | multi-cluster switch; changes what every page shows |
| GET `/clusters/:name/sync` | safe to add, not built | multi-cluster switch; changes what every page shows |

### apps
Has UI (Compute > Apps): GET `/apps/catalog`, GET `/apps`, POST `/apps` (write), DELETE `/apps/:ns/:name` (write), POST `/apps/:ns/:name/update` (write), GET `/apps/:ns/:name/logs` (write), GET `/apps/:ns/:name/drift` (read; also a `drift` field on GET `/apps`). Agents: tools `list_app_catalog`, `list_apps`, `deploy_app`, `update_app`, `remove_app` (change tools draft proposals).

### content-library
Has UI (Compute > Content library): GET `/content-library`, GET/POST `/content-library/keys` (admin), DELETE `/content-library/keys/:id` (admin), POST `/content-library/verify` (write), POST `/content-library/import` (admin), GET `/content-library/drafts[/:id]`, DELETE `/content-library/drafts/:id` (admin), POST `/content-library/drafts/:id/promote` (admin), GET/POST `/cluster-blueprints`, GET/PUT/DELETE `/cluster-blueprints/:name`, POST `/cluster-blueprints/:name/apply` (dry run by default), POST `/cluster-blueprints/:name/validate` (read-only), GET `/cluster-blueprints/:name/applies`, POST `/cluster-blueprints/:name/apply/:id/rollback` (admin, dry run by default, plan hash and typed phrase; Roll back button on a failed apply), GET/POST `/custom-templates` (POST admin), GET/DELETE `/custom-templates/:name` (DELETE admin; Templates tab), POST `/content-library/export` (admin, unsigned bundle), GET/POST `/cluster-profiles`, GET/PUT/DELETE `/cluster-profiles/:name`, GET/POST `/git-template-sources` (admin), DELETE `/git-template-sources/:name` (admin), POST `/git-template-sources/:name/sync` (admin). Verification level: unit tests against an in-memory store and a fake git fetcher, role matrix test; not run against a live cluster. See [Content library](content-library.md).

### compliance
Has UI: GET `/compliance/reports`, GET `/compliance/status`.
Has UI (Security > Compliance frameworks): GET `/compliance/frameworks`, GET `/compliance/frameworks/:id`, POST `/compliance/runs` (write), GET `/compliance/runs`, GET `/compliance/runs/:id` (`?format=csv`), GET `/compliance/waivers`, POST `/compliance/waivers` (admin), DELETE `/compliance/waivers/:id` (admin). PCI DSS, HIPAA and SOC 2 technical-controls checks; not an audit or a certification. Verification level: unit tests against fake clusters and an in-memory store, role matrix test; not run against a live cluster. See [Compliance frameworks](compliance-frameworks.md).

### console
| Route | Status | Why |
|---|---|---|
| GET `/console` | not applicable | machine endpoint, probe or protocol |
| GET `/console/` | not applicable | machine endpoint, probe or protocol |
| GET `/console/assets/*file` | not applicable | machine endpoint, probe or protocol |

### containers
| Route | Status | Why |
|---|---|---|
| GET `/containers` | not applicable | containers are outside the VM console (Pods page covers viewing) |
| POST `/containers` | not applicable | containers are outside the VM console (Pods page covers viewing) |
| DELETE `/containers/:ns/:name` | not applicable | containers are outside the VM console (Pods page covers viewing) |
| GET `/containers/:ns/:name` | not applicable | containers are outside the VM console (Pods page covers viewing) |

### costs
Has UI: GET `/costs`, GET `/costs/summary`, GET `/costs/budgets`, POST `/costs/budgets`, DELETE `/costs/budgets/:name`, GET `/costs/chargeback`, GET `/costs/waste`, GET `/costs/rightsizing`.

| Route | Status | Why |
|---|---|---|
| GET `/costs/forecast` | safe to add, not built | read-only; not shown |
| GET `/costs/pricing` | safe to add, not built | read-only; the unit prices in use (also inside every chargeback, waste and rightsizing reply) |
| GET `/costs/budgets/:name` | safe to add, not built | the Budgets table already shows every field; `veyron budget-status` reads it |
| PUT `/costs/budgets/:name` | safe to add, not built | the console creates and deletes budgets; editing is by API or delete and re-create |
| POST `/costs/budgets/evaluate` | safe to add, not built | fires due threshold alerts; run by `veyron budget-evaluate` or a scheduler, not by a page load |

### crds
Has UI: GET `/crds/profiles`, GET `/crds/templates`, DELETE `/crds/templates/:name`.

| Route | Status | Why |
|---|---|---|
| GET `/crds/actions` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/actions` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| DELETE `/crds/actions/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/actions/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/actions/:ns/:name/approve` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/blueprints` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/blueprints` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| DELETE `/crds/blueprints/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/blueprints/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| PUT `/crds/blueprints/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/insights` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| DELETE `/crds/insights/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/insights/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/policies` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/policies` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| DELETE `/crds/policies/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/policies/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/profiles` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/templates` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/veyronvms` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| POST `/crds/veyronvms` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| DELETE `/crds/veyronvms/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |
| GET `/crds/veyronvms/:ns/:name` | safe to add, not built | Veyron CRDs are listed read-only; editors are not built |

### custom-resources
Has UI: GET `/custom-resources`.

### dashboard
| Route | Status | Why |
|---|---|---|
| GET `/dashboard` | not applicable | machine endpoint, probe or protocol |
| GET `/dashboard/` | not applicable | machine endpoint, probe or protocol |
| GET `/dashboard/overview` | safe to add, not built | read-only; not shown |

### dashboards
| Route | Status | Why |
|---|---|---|
| GET `/dashboards` | safe to add, not built | read-only; not shown |

### dependencies
| Route | Status | Why |
|---|---|---|
| GET `/dependencies/graph` | safe to add, not built | read-only; not shown |

### disks
| Route | Status | Why |
|---|---|---|
| GET `/disks` | safe to add, not built | read-only; not shown |
| GET `/disks/conversion/capabilities` | safe to add, not built | read-only; not shown |

### egress
Has UI: POST `/egress/apply`, GET `/egress/overview`, GET `/egress/presets`.

### enterprise
Has UI: POST `/enterprise/assess/fleet`, POST `/enterprise/assess/gpu`, POST `/enterprise/assess/maintenance`, POST `/enterprise/assess/migration`, POST `/enterprise/assess/recovery`, POST `/enterprise/blueprints/validate`, GET `/enterprise/capabilities`, GET `/enterprise/operations`, POST `/enterprise/operations`, GET `/enterprise/operations/:id`, POST `/enterprise/operations/:id/cancel`, POST `/enterprise/placement`.

### events
Has UI: GET `/events`, GET `/events/recent`.

### experience
| Route | Status | Why |
|---|---|---|
| GET `/experience/copilot/alerts` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/ask` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/backup` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/catalog` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/chat` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/cilium` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/compliance` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/cost` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/cost/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/doctor/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/drift` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/forecast` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/gitops` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/gitops/export` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/guest/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/guest/:ns/:name/filesystem` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/integrations` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/migrations` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/network/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/nodes` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/observability` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/performance` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/plans` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| DELETE `/experience/copilot/plans/:id` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/plans/:id` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/plans/:id/approve` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/plans/:id/execute` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/plans/:id/undo` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/quotas` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/recommend` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/scheduling` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/scheduling/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/security` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/security/:ns/:name` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/slo` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/status` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/storage` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/copilot/velero-dr` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/copilot/yaml/preview` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/desktop` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| POST `/experience/errors/translate` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/fleet/health` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/home` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/locations` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/search` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/session` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |
| GET `/experience/templates` | not applicable | older copilot and desktop endpoints; the console uses the newer routes and one chat route |

### forecasting
| Route | Status | Why |
|---|---|---|
| GET `/forecasting/predictions` | safe to add, not built | read-only; not shown |

### gitops
Has UI: GET `/gitops/export`, GET `/gitops/status`, POST `/gitops/sync`.

### gpus
Has UI: GET `/gpus`.

### gryvia
Has UI: GET `/gryvia/nodes`, GET `/gryvia/status`, GET `/gryvia/tenants`, GET `/gryvia/usage`.

| Route | Status | Why |
|---|---|---|
| GET `/gryvia/quotas` | safe to add, not built | read-only; not shown |

### health
Has UI: GET `/health`, GET `/health/checks`, POST `/health/fix/:id`.

| Route | Status | Why |
|---|---|---|
| GET `/health/live` | not applicable | machine endpoint, probe or protocol |
| GET `/health/ready` | not applicable | machine endpoint, probe or protocol |

### heatmap
| Route | Status | Why |
|---|---|---|
| GET `/heatmap/resources` | safe to add, not built | read-only; not shown |

### helm
Has UI: GET `/helm/releases`.

### hpa
| Route | Status | Why |
|---|---|---|
| GET `/hpa` | safe to add, not built | read-only; not shown |

### image-captures
Has UI: GET `/image-captures`, DELETE `/image-captures/:image`.

### image-store
Has UI: GET `/image-store`, DELETE `/image-store/:name`.

| Route | Status | Why |
|---|---|---|
| PUT `/image-store/:name` | not applicable | called by other software (sign-in, node, collector, CLI) |
| GET `/image-store/blobs/:hex` | not applicable | called by other software (sign-in, node, collector, CLI) |

### import-mappings
| Route | Status | Why |
|---|---|---|
| GET `/import-mappings` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| POST `/import-mappings` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| DELETE `/import-mappings/:name` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| GET `/import-mappings/:name` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| PUT `/import-mappings/:name` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |

### imports
Has UI: GET `/imports`, POST `/imports`, DELETE `/imports/:ns/:name`, POST `/imports/:ns/:name/retry`.

| Route | Status | Why |
|---|---|---|
| GET `/imports/:ns/:name` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| POST `/imports/batch` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| POST `/imports/csv-to-json` | not applicable | called by other software (sign-in, node, collector, CLI) |
| POST `/imports/validate` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |

### incidents
Has UI: GET `/incidents/timeline`.

### ingress
Has UI: GET `/ingress`.

### instance-types
Has UI: GET `/instance-types`, POST `/instance-types`, DELETE `/instance-types/:name`, POST `/instance-types/seed`.

### integrations
Has UI: GET `/integrations/status`.

### kairon
Has UI: POST `/kairon/advice/migrations/apply`.

| Route | Status | Why |
|---|---|---|
| GET `/kairon/:kind` | owner decision | generic write access to Kairon fleet objects |
| GET `/kairon/advice/migrations` | safe to add, not built | read-only; not shown |
| POST `/kairon/fleet/:kind` | owner decision | generic write access to Kairon fleet objects |
| DELETE `/kairon/fleet/:kind/:ns/:name` | owner decision | generic write access to Kairon fleet objects |

### kryton
| Route | Status | Why |
|---|---|---|
| GET `/kryton/golden` | not applicable | Windows broker integration; no console page |
| POST `/kryton/golden/:id/bootstrap` | not applicable | Windows broker integration; no console page |
| GET `/kryton/images` | not applicable | Windows broker integration; no console page |
| GET `/kryton/jobs/:id` | not applicable | Windows broker integration; no console page |
| GET `/kryton/machines` | not applicable | Windows broker integration; no console page |
| POST `/kryton/machines` | not applicable | Windows broker integration; no console page |
| DELETE `/kryton/machines/:id` | not applicable | Windows broker integration; no console page |
| GET `/kryton/machines/:id` | not applicable | Windows broker integration; no console page |
| GET `/kryton/machines/:id/snapshots` | not applicable | Windows broker integration; no console page |
| POST `/kryton/machines/:id/snapshots` | not applicable | Windows broker integration; no console page |
| POST `/kryton/machines/:id/start` | not applicable | Windows broker integration; no console page |
| POST `/kryton/machines/:id/stop` | not applicable | Windows broker integration; no console page |
| GET `/kryton/status` | not applicable | Windows broker integration; no console page |

### limit-ranges
Has UI: GET `/limit-ranges`, POST `/limit-ranges/:ns`, DELETE `/limit-ranges/:ns/:name`, PUT `/limit-ranges/:ns/:name`.

### logs
| Route | Status | Why |
|---|---|---|
| GET `/logs` | safe to add, not built | read-only; not shown |
| GET `/logs/query` | safe to add, not built | read-only; not shown |

### machines
Has UI (Compute > Machine leases, Operations > Machine health, the Lease ends column of Machines): GET `/machines/leases`, PUT `/machines/:ns/:name/lease`, DELETE `/machines/:ns/:name/lease`, POST `/machines/:ns/:name/lease/extend`, GET `/machines/health`. Setting a lease that deletes needs an admin and `confirmDelete`. Verification level: unit tests with a fake clock and fixtures, and a role matrix test; not run against a live cluster. See [machine leases and health](machine-leases-health.md).
### patch-center
Has UI (Operations > Patch Center): GET `/patch-center/status`, POST `/patch-center/machines/:ns/:name/check`, POST `/patch-center/plan`, POST `/patch-center/machines/:ns/:name/plan`, POST `/patch-center/apply` (admin; answers 501, the plan is never executed), GET `/upgrade-check`. Verification level: unit tests (fixtures) and a role matrix test; not verified on hardware. See [Patch Center](patch-center.md).

### dr
Has UI (Storage and network > DR plans): GET `/dr/plans`, POST `/dr/plans`, GET `/dr/plans/:name`, PUT `/dr/plans/:name`, DELETE `/dr/plans/:name` (admin), GET `/dr/plans/:name/readiness`, GET `/dr/plans/:name/runbook`, GET `/dr/plans/:name/runs`, POST `/dr/plans/:name/test` (admin; a dry run unless `dryRun:false`, which also needs `confirm` set to the plan name). Failover and failback are plan-only: the runbook is a checklist and nothing is executed. Verification level: unit tests (fixtures and a fake cluster for the restore test) and a role matrix test; not run against a live cluster. See [DR plans](dr-plans.md).

### machine-groups
Has UI (Compute > Machine groups): GET `/machine-groups`, POST `/machine-groups`, GET `/machine-groups/:name`, PUT `/machine-groups/:name`, DELETE `/machine-groups/:name`, POST `/machine-groups/:name/actions/:action` (a dry run unless `dryRun:false`; stop, restart and delete need `confirm` set to the group name; `delete` is admin only). Verification level: unit tests and a role matrix test; not run against a live cluster. See [machine groups](machine-groups.md).

### machines
Has UI (Machine groups page, Compare machines): GET `/machines/compare`. See [machine groups](machine-groups.md).

### machine-images
Has UI: GET `/machine-images`, POST `/machine-images`, DELETE `/machine-images/:name`.

### metrics
Has UI: GET `/metrics/:vm`.

| Route | Status | Why |
|---|---|---|
| GET `/metrics` | not applicable | machine endpoint, probe or protocol |
| GET `/metrics/timeline` | safe to add, not built | read-only; not shown |

### migrations
Has UI: GET `/migrations`, GET `/migrations/batch`, POST `/migrations/batch`, POST `/migrations/batch/plan`, GET `/migrations/batch/:id`, POST `/migrations/batch/:id/abort` (Compute > Batch migration). Verification level: unit tests with a fake cluster, **not verified on hardware**; see [batch migration](migrate-batch.md).

### monitoring
| Route | Status | Why |
|---|---|---|
| GET `/monitoring/anomalies` | safe to add, not built | read-only; not shown |
| GET `/monitoring/status` | safe to add, not built | read-only; not shown |

### namespaces
Has UI: GET `/namespaces`.

### netra
Has UI: GET `/netra/flows/summary`, GET `/netra/status`, GET `/netra/vms`.

### network-policies
Has UI: GET `/network-policies`.

### network
Has UI: GET `/network/nads`, POST `/network/nads`, DELETE `/network/nads/:ns/:name`.

| Route | Status | Why |
|---|---|---|
| GET `/network/bandwidth` | safe to add, not built | read-only; not shown |
| GET `/network/interfaces` | safe to add, not built | read-only; not shown |

### nodes
Has UI: GET `/nodes`, POST `/nodes/:name/cordon`, GET `/nodes/:name/maintenance`, POST `/nodes/:name/maintenance`, POST `/nodes/:name/maintenance/exit`, GET `/nodes/:name/maintenance/plan`, POST `/nodes/:name/reboot`, POST `/nodes/:name/uncordon`.

| Route | Status | Why |
|---|---|---|
| GET `/nodes/:name` | safe to add, not built | read-only; not shown |
| GET `/nodes/:name/branches` | safe to add, not built | node branches: response shape comes from FluxVM; needs a live node to build against |
| GET `/nodes/:name/branches/:a/diff/:b` | safe to add, not built | node branches: response shape comes from FluxVM; needs a live node to build against |
| DELETE `/nodes/:name/branches/:id` | safe to add, not built | node branches: response shape comes from FluxVM; needs a live node to build against |
| POST `/nodes/:name/branches/:id/start` | safe to add, not built | node branches: response shape comes from FluxVM; needs a live node to build against |
| POST `/nodes/:name/branches/:id/start-plan` | safe to add, not built | node branches: response shape comes from FluxVM; needs a live node to build against |
| GET `/nodes/:name/egress-defaults` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| PUT `/nodes/:name/egress-defaults` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/nodes/:name/egress-nftables` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/nodes/:name/runtime/memory` | safe to add, not built | read-only; not shown |
| GET `/nodes/:name/runtime/pressure` | safe to add, not built | read-only; not shown |
| GET `/nodes/:name/runtime/topology` | safe to add, not built | read-only; not shown |
| GET `/nodes/:name/sandbox-templates` | safe to add, not built | read-only; not shown |

### notifications
Has UI: GET `/notifications`, POST `/notifications/read`, POST `/notifications/test`.

### observability
| Route | Status | Why |
|---|---|---|
| GET `/observability/overview` | safe to add, not built | read-only; not shown |

### operators
Has UI: GET `/operators`.

### paqtra
Has UI: GET `/paqtra/drops`, GET `/paqtra/flows`, GET `/paqtra/posture`, GET `/paqtra/status`.

### performance
| Route | Status | Why |
|---|---|---|
| GET `/performance/flamegraph` | safe to add, not built | read-only; not shown |
| GET `/performance/profiles` | safe to add, not built | read-only; not shown |

### platform
Has UI: GET `/platform/capabilities`, GET `/platform/versions`.

| Route | Status | Why |
|---|---|---|
| GET `/platform/guestkit/binary` | not applicable | called by other software (sign-in, node, collector, CLI) |

### pods
Has UI: GET `/pods`, GET `/pods/:name`, GET `/pods/:name/logs`, DELETE `/pods/:ns/:name`, GET `/pods/summary`.

### profiles
| Route | Status | Why |
|---|---|---|
| GET `/profiles` | safe to add, not built | read-only; not shown |

### quotas
Has UI: GET `/quotas`, POST `/quotas/:ns`, DELETE `/quotas/:ns/:name`, PUT `/quotas/:ns/:name`.

### rbac
Has UI: GET `/rbac/bindings`, GET `/rbac/roles`.

### rdp
| Route | Status | Why |
|---|---|---|
| GET `/rdp/config/defaults` | safe to add, not built | read-only; not shown |
| GET `/rdp/sessions` | safe to add, not built | read-only; not shown |
| GET `/rdp/sessions/:id` | safe to add, not built | read-only; not shown |
| GET `/rdp/vms` | safe to add, not built | read-only; not shown |

### recommendations
Has UI: GET `/recommendations`.

### restore
Has UI: POST `/restore/preview`, POST `/restore/start`, GET `/restore/runs`, GET `/restore/runs/:id`, POST `/restore/runs/:id/abort` (Storage and network > Guided restore). Verification level: unit tests with fakes, **not verified on hardware**; see [guided restore](guided-restore.md).

### vms preflight
Has UI: POST `/vms/preflight` (Create machine sheet, preflight panel). Verification level: unit tests on fixtures only, **not run on a cluster**; see [create preflight](create-preflight.md).

### sandbox-templates
Has UI: GET `/sandbox-templates`.

### sandboxes
Has UI: GET `/sandboxes`, POST `/sandboxes`, DELETE `/sandboxes/:id`, GET `/sandboxes/:id/checkpoints`, POST `/sandboxes/:id/exec`, POST `/sandboxes/:id/fork`, GET `/sandboxes/:id/ledger`, POST `/sandboxes/:id/pick`, POST `/sandboxes/:id/pin`, POST `/sandboxes/:id/undo`.

| Route | Status | Why |
|---|---|---|
| GET `/sandboxes/:id` | safe to add, not built | read-only; not shown |
| DELETE `/sandboxes/:id/egress` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/sandboxes/:id/egress` | safe to add, not built | read-only; not shown |
| PUT `/sandboxes/:id/egress` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/sandboxes/:id/files` | owner decision | runs commands or writes files inside a guest from a browser session |
| PUT `/sandboxes/:id/files` | owner decision | runs commands or writes files inside a guest from a browser session |

### scheduling
| Route | Status | Why |
|---|---|---|
| GET `/scheduling/status` | safe to add, not built | read-only; not shown |

### search
Has UI: GET `/search`.

### security
Has UI: GET `/security/findings`, GET `/security/posture`.

### self-healing
Has UI: GET `/self-healing/policy`, POST `/self-healing/policy`, POST `/self-healing/run`.

### setup
Has UI: GET `/setup/status`.

| Route | Status | Why |
|---|---|---|
| POST `/setup/admin` | not applicable | first-run setup, done at install time |
| POST `/setup/backup` | not applicable | first-run setup, done at install time |
| POST `/setup/backup/test` | not applicable | first-run setup, done at install time |
| POST `/setup/complete` | not applicable | first-run setup, done at install time |
| POST `/setup/organization` | not applicable | first-run setup, done at install time |
| POST `/setup/verify` | not applicable | first-run setup, done at install time |

### sla
Has UI (Operations > SLA): GET `/sla/report` (availability per tenant, group and machine from the Time Machine recording, with coverage), GET `/sla/targets`, PUT `/sla/targets` (admin). Verification level: unit tests with fixed clocks, a role matrix test and a mock-cluster end-to-end test; not run on a long-running live recorder. See [SLA and status page](sla-status.md).

### status-page
Has UI (Operations > Status page; all admin, reads included): GET `/status-page`, PUT `/status-page`, POST `/status-page/preview`, POST `/status-page/publish` (needs `planHash` and `confirm` set to the page title), POST `/status-page/unpublish`, PUT `/status-page/components/:id/override`, DELETE `/status-page/components/:id/override`. Public, no key, GET/HEAD only, 404 until published: GET `/api/v1/public/status.json` and `/api/v1/public/status.html`. Verification level: unit tests, role matrix test and a mock-cluster end-to-end test; not exposed on a public deployment. See [SLA and status page](sla-status.md).

### slo
Has UI: GET `/slo/burn-rate`, GET `/slo/objectives`.

### snapshot-schedules
Has UI: GET `/snapshot-schedules`, POST `/snapshot-schedules`, DELETE `/snapshot-schedules/:ns/:cm_name`, PUT `/snapshot-schedules/:ns/:cm_name`, POST `/snapshot-schedules/:ns/:cm_name/run`.

### snapshots
Has UI: GET `/snapshots`, POST `/snapshots/:ns/:name/delete`, POST `/snapshots/:ns/:name/restore`, GET `/snapshots/:ns/:vm`, POST `/snapshots/:ns/:vm/create`.

| Route | Status | Why |
|---|---|---|
| POST `/snapshots` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| GET `/snapshots/export` | safe to add, not built | manifest download; GitOps export covers it |

### auth/mfa
Has UI (Settings > Security: two-step verification; the sign-in steps are in the login dialog): GET `/auth/mfa/status`, POST `/auth/mfa/totp/begin`, POST `/auth/mfa/totp/confirm`, POST `/auth/mfa/disable`, POST `/auth/mfa/recovery/regenerate`, POST `/auth/mfa/verify`, POST `/auth/mfa/enrol/begin`, POST `/auth/mfa/enrol/confirm`, GET `/auth/mfa/admin/policy`, PUT `/auth/mfa/admin/policy`, GET `/auth/mfa/admin/users`, POST `/auth/mfa/admin/users/:user/reset` (admin; dry run first, typed confirmation). Verification level: unit tests with RFC 6238 vectors and a router test against a mock Secret store; not run against a live cluster. Passkeys (Settings > Security; sign-in tries the passkey first): GET `/auth/mfa/webauthn`, POST `/auth/mfa/webauthn/register/begin`, `/register/finish`, `/remove`, `/assert/begin`, `/assert/finish`. **Not verified on hardware**: only a software fake authenticator and fixed test vectors have exercised them (ES256, EdDSA, RS256; attestation signatures checked per credential, certificate chain not validated; Admin policy `require_attestation`, default off); off until `VEYRON_WEBAUTHN_RP_ID` and `VEYRON_WEBAUTHN_ORIGINS` are set. See [MFA](mfa.md).

### soc
Has UI: GET `/soc/attack-surface`, GET `/soc/detections`, POST `/soc/detections/:id/ack`, GET `/soc/events`, GET `/soc/export/status`, GET `/soc/hunts`, POST `/soc/hunts/run`, GET `/soc/playbooks`, POST `/soc/playbooks/trigger`.

| Route | Status | Why |
|---|---|---|
| GET `/soc/audit` | safe to add, not built | read-only; not shown |
| GET `/soc/audit/verify` | safe to add, not built | read-only hash-chain check; CLI `veyron audit-verify` |
| GET `/soc/detections/:id` | safe to add, not built | read-only; not shown |
| POST `/soc/events` | not applicable | called by other software (sign-in, node, collector, CLI) |

### identity (sessions, SCIM, SSO)
Has UI (Settings > Sign-in and provisioning; admin only, including reads): GET `/auth/sessions`, DELETE `/auth/sessions/:id`, POST `/auth/sessions/revoke-user`, POST `/auth/sessions/revoke-all`, GET/POST/DELETE `/auth/scim-token`, GET `/auth/directory`. The sign-in page's "Sign in with <provider>" button uses GET `/auth/sso/config`; `/auth/sso/login` and `/auth/sso/callback` are browser redirects (public). `/scim/v2/*` is called by the identity provider with the SCIM token (not applicable to the console). Verification level: unit tests, a fake identity provider and an in-process router test; not verified against a real identity provider or a live cluster. See [identity](identity.md).

### state-backup
Has UI (Settings > Backup and restore; admin only, including reads): GET `/state-backup`, POST `/state-backup`, POST `/state-backup/preview`, POST `/state-backup/restore`. Verification level: unit tests with an in-memory cluster; the Kubernetes calls are not run against a live cluster. See [state backup](state-backup.md).

### storage
Has UI: GET `/storage/classes`, DELETE `/storage/orphans`, GET `/storage/orphans`, GET `/storage/pools`, GET `/storage/pvcs`, POST `/storage/pvcs`, DELETE `/storage/pvcs/:ns/:name`, PATCH `/storage/pvcs/:ns/:name`, GET `/storage/snapshot-capabilities`, GET `/storage/usage`.

### templates
Has UI: GET `/templates`.

| Route | Status | Why |
|---|---|---|
| GET `/templates/:name` | safe to add, not built | read-only; not shown |

### tenants
Has UI: GET `/tenants`, POST `/tenants`, DELETE `/tenants/:id` (Tenants and groups; deleting removes the record, and says that the namespace and quota stay).

| Route | Status | Why |
|---|---|---|
| GET `/tenants/:id` | safe to add, not built | admin only; the list shows the same fields |

### groups, roles and automation
Has UI: GET and POST `/groups`, DELETE `/groups/:name`, POST `/groups/:name/members`, DELETE `/groups/:name/members/:user`, GET `/roles`, GET and POST `/automation/rules`, DELETE `/automation/rules/:name`, GET and POST `/automation/workflows`, DELETE `/automation/workflows/:name`, POST `/auth/users/:username/role` (CLI `users-assign-role`).

Groups hold console accounts; a group's role is recorded and not applied. Rules and workflows are stored definitions with `engine: plan-only`; POST `…/run` answers 501 because this build has no executor.

| Route | Status | Why |
|---|---|---|
| GET `/groups/:name`, GET `/roles/:name`, GET `/automation`, GET `/automation/rules/:name`, GET `/automation/workflows/:name` | safe to add, not built | the lists show the same fields |
| POST `/automation/rules/:name/enabled` | safe to add, not built | no CLI command either; rules are not executed, so the flag changes nothing yet |
| POST `/automation/rules/:name/run`, POST `/automation/workflows/:name/run` | not applicable | always 501: nothing executes them |

### topology
Has UI: GET `/topology/map`.

### traces
| Route | Status | Why |
|---|---|---|
| GET `/traces` | safe to add, not built | read-only; not shown |

### velero
Has UI: POST `/velero/backups`, POST `/velero/restores`, GET `/velero/status`.

### vms
Has UI: GET `/vms`, POST `/vms`, DELETE `/vms/:ns/:name`, GET `/vms/:ns/:name`, POST `/vms/:ns/:name/:verb`, POST `/vms/:ns/:name/capture`, POST `/vms/:ns/:name/cdroms/:cdrom/eject`, POST `/vms/:ns/:name/clone`, POST `/vms/:ns/:name/diagnostics`, GET `/vms/:ns/:name/diagnostics/:token`, GET `/vms/:ns/:name/diagnostics/:token/:file`, POST `/vms/:ns/:name/disks/reclaim`, DELETE `/vms/:ns/:name/egress`, GET `/vms/:ns/:name/egress`, PUT `/vms/:ns/:name/egress`, POST `/vms/:ns/:name/egress-check`, POST `/vms/:ns/:name/egress/explain`, DELETE `/vms/:ns/:name/egress/grant`, GET `/vms/:ns/:name/egress/observed`, POST `/vms/:ns/:name/egress/suggest`, GET `/vms/:ns/:name/events`, DELETE `/vms/:ns/:name/expose`, GET `/vms/:ns/:name/expose`, PUT `/vms/:ns/:name/expose`, POST `/vms/:ns/:name/files/get`, POST `/vms/:ns/:name/files/put`, POST `/vms/:ns/:name/fork`, POST `/vms/:ns/:name/fork/plan`, GET `/vms/:ns/:name/forks`, POST `/vms/:ns/:name/guest-agent/disable-rdp`, POST `/vms/:ns/:name/guest-agent/enable-rdp`, GET `/vms/:ns/:name/guest-filesystem`, POST `/vms/:ns/:name/guest/patch`, GET `/vms/:ns/:name/guest/status`, POST `/vms/:ns/:name/hotplug`, POST `/vms/:ns/:name/input`, PUT `/vms/:ns/:name/lifecycle`, POST `/vms/:ns/:name/migrate`, GET `/vms/:ns/:name/migrations`, DELETE `/vms/:ns/:name/migrations/:migname`, GET `/vms/:ns/:name/network`, DELETE `/vms/:ns/:name/network-policy`, GET `/vms/:ns/:name/network-policy`, PUT `/vms/:ns/:name/network-policy`, GET `/vms/:ns/:name/network/drop-reasons`, GET `/vms/:ns/:name/network/drops`, GET `/vms/:ns/:name/network/effective`, GET `/vms/:ns/:name/network/flows`, GET `/vms/:ns/:name/network/stats`, POST `/vms/:ns/:name/pause`, GET `/vms/:ns/:name/placement`, PUT `/vms/:ns/:name/placement`, POST `/vms/:ns/:name/quiesced-snapshot`, DELETE `/vms/:ns/:name/rdp-expose`, GET `/vms/:ns/:name/rdp-expose`, PUT `/vms/:ns/:name/rdp-expose`, GET `/vms/:ns/:name/resize`, POST `/vms/:ns/:name/resize`, POST `/vms/:ns/:name/restart`, GET `/vms/:ns/:name/runtime-events`, GET `/vms/:ns/:name/screenshot`, GET `/vms/:ns/:name/security`, GET `/vms/:ns/:name/snapshot-policy`, POST `/vms/:ns/:name/start`, POST `/vms/:ns/:name/stop`, POST `/vms/:ns/:name/unpause`, GET `/vms/:ns/:name/vnc`, POST `/vms/:ns/:name/volumes/hotplug`, POST `/vms/:ns/:name/volumes/hotremove`, GET `/vms/:ns/:name/volumes/status`, GET `/vms/:ns/:name/yaml`, PUT `/vms/:ns/:name/yaml`, POST `/vms/bulk`.

| Route | Status | Why |
|---|---|---|
| PUT `/vms/:ns/:name` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |
| GET `/vms/:ns/:name/console/serial` | safe to add, not built | read-only; not shown |
| GET `/vms/:ns/:name/cpuset` | safe to add, not built | read-only; not shown |
| DELETE `/vms/:ns/:name/diagnostics/:token` | safe to add, not built | not built |
| GET `/vms/:ns/:name/egress/explain` | safe to add, not built | read-only; not shown |
| POST `/vms/:ns/:name/freeze` | safe to add, not built | host process freeze (Admin), not a filesystem freeze: a forgotten one stops the whole VM, so it needs a time limit first |
| GET `/vms/:ns/:name/frozen` | safe to add, not built | host process freeze (Admin), not a filesystem freeze: a forgotten one stops the whole VM, so it needs a time limit first |
| POST `/vms/:ns/:name/guest/exec` | owner decision | runs commands or writes files inside a guest from a browser session |
| GET `/vms/:ns/:name/lifecycle` | safe to add, not built | read-only; not shown |
| GET `/vms/:ns/:name/logs` | safe to add, not built | read-only; not shown |
| GET `/vms/:ns/:name/manifest` | safe to add, not built | manifest download; GitOps export covers it |
| POST `/vms/:ns/:name/migrations/:mig/recovery` | owner decision | attests which node holds the guest; a wrong answer can run it twice |
| GET `/vms/:ns/:name/network/capture` | owner decision | packet capture reads guest traffic |
| POST `/vms/:ns/:name/network/capture` | owner decision | packet capture reads guest traffic |
| GET `/vms/:ns/:name/network/capture/:token` | owner decision | packet capture reads guest traffic |
| DELETE `/vms/:ns/:name/network/internet` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/vms/:ns/:name/network/internet` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| PUT `/vms/:ns/:name/network/internet` | owner decision | changes or exposes node/sandbox network policy; the per-VM Network tab covers machines |
| GET `/vms/:ns/:name/pressure` | safe to add, not built | read-only; not shown |
| PUT `/vms/:ns/:name/run-strategy` | safe to add, not built | Start and Stop cover it; the other strategies are not offered |
| GET `/vms/:ns/:name/runtime-capabilities` | safe to add, not built | read-only; not shown |
| GET `/vms/:ns/:name/runtime-events/stream` | safe to add, not built | read-only; not shown |
| GET `/vms/:ns/:name/serial` | safe to add, not built | read-only; not shown |
| POST `/vms/:ns/:name/thaw` | safe to add, not built | host process freeze (Admin), not a filesystem freeze: a forgotten one stops the whole VM, so it needs a time limit first |
| GET `/vms/:ns/:name/tunnel` | not applicable | called by other software (sign-in, node, collector, CLI) |
| POST `/vms/batch` | safe to add, not built | bulk or advanced import/create; the single-item forms cover the common case |

### webhooks
| Route | Status | Why |
|---|---|---|
| GET `/webhooks` | safe to add, not built | channels cover where alerts go; `veyron webhook-list` shows these |
| POST `/webhooks` | safe to add, not built | channels cover where alerts go; `veyron webhook-create` makes these |
| DELETE `/webhooks/:id` | safe to add, not built | `veyron webhook-delete` removes them |
| POST `/webhooks/:id/test` | safe to add, not built | `veyron webhook-test` sends a signed test event |

### windows
| Route | Status | Why |
|---|---|---|
| GET `/windows/setup-plan` | safe to add, not built | read-only; not shown |

### workloads
Has UI: GET `/workloads`, GET `/workloads/:ns/:kind/:name/command`, GET `/why/:ns/:kind/:name`, GET `/blast-radius/:ns/:kind/:name`.

### ws
Has UI: POST `/ws/ticket`.

| Route | Status | Why |
|---|---|---|
| GET `/ws/metrics` | not applicable | machine endpoint, probe or protocol |

### mcp
| Route | Status | Why |
|---|---|---|
| DELETE `/mcp` | not applicable | machine endpoint, probe or protocol |
| GET `/mcp` | not applicable | machine endpoint, probe or protocol |
| POST `/mcp` | not applicable | machine endpoint, probe or protocol |
