# Multi-hypervisor discovery

Find the VMs on a vCenter or Proxmox VE, see what each would become, and create Machines from disks you have already
exported. **Fake-tested only**: the code is exercised against fake transports and recorded-shape replies, never a real
vCenter, Proxmox or Hyper-V. Every API response carries `verified: "fake-tested"`.

## What it does and does not do

- Reads inventory (VMs, CPU, memory, disks, NICs, host, power state) with the credentials you register.
- Plans: per-VM Machine spec, unique DNS-label names, blockers and warnings, and a `plan_hash`.
- Migrates: creates Machines through the existing h2kvm import batch (`image_url` + `sha256` per VM). It never changes
  anything on the hypervisor and does **not copy disks**: you export them first (h2kvm or similar) and pass them as `exports`.
  Ready VMs without an export are reported as `awaiting_export`.
- Hyper-V: a source can be registered, but scan, test and plan answer **501 not implemented** (WinRM/PowerShell is not built).
- LXC containers on Proxmox are skipped and noted. Abort and resume do not exist on this path: re-send the request;
  Machines that exist report `ALREADY_EXISTS`.

## Access

All routes are **Admin**, reads included, because they use Admin-stored credentials:

| Route | Purpose |
|---|---|
| GET/POST `/discovery/sources` | list, register |
| DELETE `/discovery/sources/:name` | remove (and its Secret) |
| POST `/discovery/sources/:name/test` | check connection and credentials |
| POST `/discovery/scan` `{source}` | inventory |
| POST `/discovery/plan` `{source, options}` | plan and `plan_hash` |
| POST `/discovery/migrate` | dry run by default |

## Safety rules

- HTTPS only; no credentials, path or query in the URL.
- Private, loopback and link-local targets are refused unless an admin sets `allow_private` on that source. DNS is resolved
  once, checked, and the connection is pinned to that address. No redirects, timeouts, bodies capped at 8 MiB.
- TLS is verified. A source may carry its own CA bundle, or `insecure_skip_tls_verify` (mutually exclusive). An insecure
  source shows `tls: INSECURE` with a warning and its creation is audited at high severity.
- Credentials are write-only (a Secret in the veyron-api namespace); views say only whether they are set. They are never
  logged or put in errors.
- A real migration needs `dry_run: false`, the `plan_hash` of the plan you reviewed (a changed inventory returns 409
  `PLAN_CHANGED` with the new plan) and the typed phrase `migrate <n> vms from <source>`.
- Plan blockers: unsupported guest OS, passthrough or raw disks, no disk, more than 256 vCPUs, unknown memory,
  templates, and multi-disk VMs unless `allow_boot_disk_only`.
- Audit: source create/delete/test, scan, plan and migrate (dry run and real), plus the per-VM batch audit.

## CLI

```
export VEYRON_SOURCE_PASSWORD=...
veyron --namespace veyron-system discovery-source-add dc1 --kind vcenter --url https://vc.example.com --username svc@vsphere.local
veyron --namespace veyron-system discovery-source-test dc1
veyron --namespace veyron-system discovery-scan dc1
veyron --namespace veyron-system discovery-plan dc1 --target-namespace prod
veyron --namespace veyron-system discovery-migrate dc1 --target-namespace prod --exports-file exports.json            # dry run
veyron --namespace veyron-system discovery-migrate dc1 --target-namespace prod --exports-file exports.json \
    --run --plan-hash <hash> --confirm "migrate 3 vms from dc1"
```

Proxmox uses `--token-id user@realm!name` and `$VEYRON_SOURCE_TOKEN_SECRET`. `exports.json` maps VM name to
`{"image_url": "...", "sha256": "...", "format": "qcow2"}`.

## RBAC

Sources use ConfigMaps and Secrets in the veyron-api namespace, the same objects and permissions the notification
channels already use; no new cluster permissions are needed.
