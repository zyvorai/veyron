# Multi-hypervisor discovery

Find the VMs on a vCenter, Proxmox VE or Hyper-V host, see what each would become, and create Machines from disks you have already
exported. **Fake-tested only**: the code is exercised against fake transports and recorded-shape replies, never a real
vCenter, Proxmox or Hyper-V. Every API response carries `verified: "fake-tested"`.

## What it does and does not do

- Reads inventory (VMs, CPU, memory, disks, NICs, host, power state) with the credentials you register.
- Plans: per-VM Machine spec, unique DNS-label names, blockers and warnings, and a `plan_hash`.
- Migrates: creates Machines through the existing h2kvm import path (`image_url` + `sha256` per VM). It never changes
  anything on the hypervisor and does **not copy disks**: you export them first (h2kvm or similar) and pass them as `exports`.
  Ready VMs without an export are reported as `awaiting_export`.
- Hyper-V: read over WinRM, see [Hyper-V](#hyper-v) below. **Tested against a fake WinRM host, not verified against a real Hyper-V host.**
- LXC containers on Proxmox are skipped and noted.

## Migrate jobs: abort and resume

A dry run (the default) is synchronous and creates nothing. A real run (`dry_run: false`, with the reviewed `plan_hash` and the
typed phrase) validates every import request, then records a **job** and answers **202**. The job is a ConfigMap
(`discovery-job-<id>`, label `veyron.io/type=discovery-job`) holding the plan hash, the actor, timestamps and a state per VM:
`pending`, `running`, `done`, `failed` or `skipped`. A background task creates the Machines one VM at a time, lowest wave first.

- A failed VM skips every later wave (the rest of its own wave still runs), like `/imports/batch`. The job ends `done`, or
  `failed` if any VM failed or was skipped.
- **Abort** (`POST /discovery/migrate/:id/abort`) sets a flag in the job. The task reads it before every VM, so it stops between VMs
  and between waves, never in the middle of a create. The job ends `aborted`. **Machines already created are never deleted.**
- **Interrupted**: when veyron-api starts, a job still `running` whose runner was the API is marked `interrupted` (audited). It is **not**
  resumed automatically.
- **Resume** (`POST /discovery/migrate/:id/resume`) continues an `interrupted` or `aborted` job from its stored requests (there is no new
  scan: the plan you confirmed is the plan that runs). A VM that was `running` when the runner stopped may already exist; on resume an
  existing Machine counts as done for that VM only. On a first run an existing Machine is a failure (`ALREADY_EXISTS`), as before.
  A `failed` job is not resumable: fix the cause and plan again.
- One active job per source: starting or resuming another answers **409**. The last 20 jobs are kept; older finished jobs are deleted.
- `GET /discovery/jobs` lists jobs, `GET /discovery/migrate/:id` returns one (progress per VM). The stored import requests are not returned.
- The CLI runs a real `discovery-migrate --run` (and `discovery-migrate-resume`) in the foreground of that process; Ctrl-C marks the job
  `interrupted`. `discovery-migrate-abort` from another terminal works for any job, because the flag lives in the cluster.
- Limits: VMs are created one at a time (the plan's `concurrency` is not used by jobs). Only a job whose runner was the API is marked
  `interrupted` at boot; a CLI-run job whose process is killed hard (SIGKILL) stays `running` until it is aborted and then resumed.
  This assumes **one veyron-api replica**: a second replica starting would mark the first one's running job `interrupted`.

## Hyper-V

Hyper-V has no REST API, so Veyron talks **WinRM** (SOAP over HTTPS at `/wsman`) and runs one fixed read-only PowerShell script
(`Get-VM`, `Get-VMHardDiskDrive`, `Get-VHD`, `Get-VMNetworkAdapter`, printed as JSON). No text from a request is ever placed in a
script: the script is a constant in the code (`src/discovery/hyperv.rs`), sent as `powershell.exe -EncodedCommand`.

What the host must offer: WinRM over **HTTPS** (default port 5986, a certificate Veyron trusts, or a per-source CA) with **Basic
authentication enabled** (`Set-Item WSMan:\localhost\Service\Auth\Basic $true`), and an account that is a local administrator or a
member of Hyper-V Administrators (Basic works for local accounts, not domain accounts through NTLM). Register the source with the port in the
URL, for example `https://hv1.example.com:5986`. **Not supported:** plain HTTP WinRM, NTLM, Kerberos/Negotiate, CredSSP. A host that only
offers those answers 401, and the test says Basic auth is needed.

The same rules as the other sources apply: HTTPS only, private targets refused unless allowed, credentials write-only, TLS
verified unless the audited insecure flag is set.

Hyper-V's `Get-VM` does not report the guest OS, so VMs come back with an unknown guest OS and a note. Generation 2 maps to UEFI,
Generation 1 to BIOS; pass-through disks are blocked; NICs show as `synthetic` or `legacy` and become virtio.

**Honesty:** this was tested against a recorded/fake WinRM transport (the SOAP shapes follow the WS-Management and WinRS shell
protocol), **not verified against a real Hyper-V host**. Expect to debug the first real run.

To produce an import file yourself, run the same inventory on the host (read-only) and feed the result to `imports/batch`:

```powershell
@(Get-VM | ForEach-Object { $vm=$_; [pscustomobject]@{
  id=$vm.Id.ToString(); name=$vm.Name; state=[string]$vm.State; generation=[int]$vm.Generation;
  cpus=[int]$vm.ProcessorCount; memory_bytes=[int64]$vm.MemoryStartup;
  disks=@(Get-VMHardDiskDrive -VM $vm | ForEach-Object { $d=$_; $sz=$null;
    if ($d.Path) { try { $sz=[int64](Get-VHD -Path $d.Path -ErrorAction Stop).Size } catch {} };
    [pscustomobject]@{ path=$d.Path; size_bytes=$sz; controller=[string]$d.ControllerType } });
  nics=@(Get-VMNetworkAdapter -VM $vm | ForEach-Object { [pscustomobject]@{
    name=$_.Name; switch=$_.SwitchName; mac=$_.MacAddress; legacy=[bool]$_.IsLegacy } }) } }) | ConvertTo-Json -Depth 4 -Compress
```

## Access

All routes are **Admin**, reads included, because they use Admin-stored credentials:

| Route | Purpose |
|---|---|
| GET/POST `/discovery/sources` | list, register |
| DELETE `/discovery/sources/:name` | remove (and its Secret) |
| POST `/discovery/sources/:name/test` | check connection and credentials |
| POST `/discovery/scan` `{source}` | inventory |
| POST `/discovery/plan` `{source, options}` | plan and `plan_hash` |
| POST `/discovery/migrate` | dry run by default; a real run starts a job (202) |
| GET `/discovery/jobs` | recent migrate jobs |
| GET `/discovery/migrate/:id` | one job with per-VM state |
| POST `/discovery/migrate/:id/abort` | stop before the next VM (nothing is deleted) |
| POST `/discovery/migrate/:id/resume` | continue an interrupted or aborted job |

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
- Audit: source create/delete/test, scan, plan, migrate (dry run, start, finish), abort, resume and the boot-time `interrupted` mark, plus the per-VM batch audit.

## CLI

```
export VEYRON_SOURCE_PASSWORD=...
veyron --namespace veyron-system discovery-source-add dc1 --kind vcenter --url https://vc.example.com --username svc@vsphere.local
veyron --namespace veyron-system discovery-source-test dc1
veyron --namespace veyron-system discovery-scan dc1
veyron --namespace veyron-system discovery-plan dc1 --target-namespace prod
veyron --namespace veyron-system discovery-migrate dc1 --target-namespace prod --exports-file exports.json            # dry run
veyron --namespace veyron-system discovery-migrate dc1 --target-namespace prod --exports-file exports.json \
    --run --plan-hash <hash> --confirm "migrate 3 vms from dc1"        # a tracked job, run in this process
veyron --namespace veyron-system discovery-migrate-status [mig-...]
veyron --namespace veyron-system discovery-migrate-abort mig-...
veyron --namespace veyron-system discovery-migrate-resume mig-...
```

Proxmox uses `--token-id user@realm!name` and `$VEYRON_SOURCE_TOKEN_SECRET`. `exports.json` maps VM name to
`{"image_url": "...", "sha256": "...", "format": "qcow2"}`.

## RBAC

Sources and jobs use ConfigMaps (and Secrets for credentials) in the veyron-api namespace, the same objects and verbs the
notification channels already use (create, get, list, patch, delete); no new cluster permissions are needed.
