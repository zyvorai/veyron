# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Releases before 0.8.1 are not listed here; earlier entries are in this file's git history.

## Unreleased

## [0.9.1] - 2027-01-02

**Security:** the first-boot script downloaded the guest agent without verifying TLS and ran it as root. Upgrade, and check VMs created with earlier releases.

### Security

- The guest agent is installed only when its SHA-256 matches the expected binary. A `VEYRON_GUESTKIT_BINARY_URL` set without `VEYRON_GUESTKIT_BINARY_SHA256` is fetched with TLS verification on.

### Fixed

- VMs created with the package-mirrors or web egress presets can reach NTP.

## [0.9.0] - 2027-01-02

**Upgrade notes (breaking):** catalog templates no longer ship a login password; add an SSH key or a password of your own. `GET /vms/:ns/:name/logs` now needs the `write` role.

**Security:** catalog templates no longer carry a published password, a forked sandbox keeps its parent's egress allowlist, and dependencies with advisories were updated.

- **A forked sandbox keeps the egress allowlist.** The parent's allowlist is now applied to each child before the child is created, and a fork fails if the allowlist cannot be read.
- **Console log in the web console.** A machine's page has a **Logs** tab with what the guest printed on its serial console: pick how many lines, filter, refresh, download. `GET /vms/:ns/:name/logs` now needs the `write` role, as the serial console does; a `readonly` key gets 403.
- **GuestKit release downloads work again.** The pinned v1.3.3 release no longer exists, so the `Dockerfile.deploy` default download, the guest agent's GitHub fallback and the Windows VM tools ISO link returned 404. They now use v1.4.1.
- **Agent sandboxes default to QEMU.** The Firecracker default was refused at create (it cannot use the default user-mode network). QEMU and Cloud Hypervisor sandboxes now keep the template cloud-init that installs the guest agent. QEMU sandboxes have run on one node.
- **The sandbox clock no longer falls behind with each command.** The checkpoint taken before a command pauses the guest, and the pauses added up; Veyron now sets the clock after each checkpoint.
- **Undo no longer leaves the sandbox clock in the past.** A checkpoint restore brought back the guest's old time; Veyron now sets it after the restore.
- **A sandbox is `ready` only once it can run commands.** It reads `starting` until the guest agent answers, which can be minutes after the machine boots.

## [Unreleased]

### Fixed

- Outside a pod (on a node or a workstation) the CLI no longer writes this host's own resolver, such as `127.0.0.53`, as the cluster DNS in VM egress rules and guest `resolv.conf`. It asks the cluster for the `kube-dns` (or OpenShift `dns-default`) Service, and uses `10.43.0.10` when it may not read it. A loopback nameserver is ignored everywhere.
- Two migrate requests for one VM in the same second no longer fail with AlreadyExists: the API server picks the `MachineMigration` name suffix.
- `backup-delete` and `backup-restore` handle MachineBackups. A backup is restored in place into its own halted VM, so `--target` another VM and `--start` are refused for it.
- `volume-add` (and hot-attach in the API) refuses a claim that another Machine in the namespace already uses.
- `disk-usage`, `disk-health`, `gitops-export` and `gitops-diff` include the root disk made from `spec.image`. Manifests exported earlier show it as drift until exported again.
- `/platform/versions` and the `current` field of `upgrade-check` say `not found` or `unknown` for a Kairon component instead of `null`.
- A kubeconfig named with `--kubeconfig` or `kubeconfig =` in the config file that is missing, unreadable or not a kubeconfig is now an error. Before, Veyron silently used `$KUBECONFIG` or `~/.kube/config` and exited 0, so a command, including a delete, could act on another cluster. `api-serve` does not start, and `doctor` and `preflight` report it as failed. `clusters-discover` and the context list now read the named file too. A path such as `~/...` in the config file is not expanded, so it is now an error where it was silently ignored. With nothing named, the lookup is unchanged.
- A config file that cannot be loaded is now an error. Before, a file that did not parse was ignored (silently at the default paths, with a warning for `--config`), and a `--config` or `VEYRON_CONFIG` path that did not exist gave the defaults, so a `kubeconfig =` set there was skipped and another cluster could be used. This covers a named file that is missing, and `/etc/veyron/config.toml` or the user config when present but unreadable or invalid. A default config file that does not exist is still fine. `doctor` and `preflight` report the error; `doctor` contacts no cluster unless `--kubeconfig` or `$KUBECONFIG` says which one. `config-init`, `config-show --path`, completions and the command list still run.

## [0.8.1] - 2026-12-25

### Security

- Names in request URLs are now validated, and pod delete is refused in system namespaces. Upgrade from 0.8.0 or earlier; see the repository security advisories.

### Added (blast radius preview)

- The question before a stop, scale to 0, restart or delete (workloads, apps, pods, VMs, containers, volume claims) shows what would be affected: Services left without endpoints, others sharing a volume or port, which volumes are deleted or kept, declared dependents, and whether it will come back. A failed or refused read shows as "could not check". Scaling an app to 0 from the Apps page now asks first. API: `GET /api/v1/blast-radius/:ns/:kind/:name` (ReadOnly). See `docs/blast-radius.md`. Tests against a fake API server only; not run on a cluster.

### Changed (names and pod delete)

- Names in request paths and in `?namespace=` are validated before a request is handled: namespaces as RFC 1123 labels, object names on namespaced, node and pod routes as RFC 1123 subdomains (dots allowed), other path values as one plain segment. Anything else is 400.
- `DELETE /api/v1/pods/:ns/:name` is refused (403) in `kube-*`, `veyron-system` and `kairon-system`, as pod restart already is, and each delete is written to the audit log as `pod.delete`. The console's Delete on such a pod now shows that refusal.

### Added (show the command, why is it stuck)

- **Show the command**: the question before a restart, stop, scale down, undo, app update, app remove, "Keep forever" or a delete on the resource pages offers the equivalent kubectl command, and after an action a panel shows what was run, with copy buttons (app deploy shows the YAML). Where kubectl cannot do the same thing it says so instead of approximating. Secret values and credential-looking env values and arguments are never shown. API: `GET /api/v1/workloads/:ns/:kind/:name/command?verb=`, `GET /api/v1/apps/:ns/:name/command?verb=`, and a `command` field on the action replies. See `docs/show-command.md`.
- **Why is it stuck?** on Pods, Workloads and Apps: for a pod that is Pending, Terminating past its deadline, crash-looping or unable to pull its image, one sentence with the condition, event or container state behind it and a suggested fix. It says "unknown" and shows the raw evidence when that is all there is. API: `GET /api/v1/why/:ns/:kind/:name` (ReadOnly). See `docs/why-stuck.md`. Unit tests only; not run on a cluster.

### Fixed (Apps page)

- **Extend** and **Keep forever** on an expiring app did nothing but show an error: the console called functions that did not exist on its API client. Keep forever now asks first.
- Workload action routes refuse a namespace or name that is not a valid Kubernetes name (400).

### Added (expiring apps, Undo on the Apps page)

- Apps page: an admin can deploy an app with **Keep for** 2, 8 or 24 hours. The list shows the time left, with **Extend** and **Keep forever** (Write role). When the time is up the app is removed like **Remove** does (Deployment, Service and credentials Secret; the volume is kept), but only if the server has `VEYRON_LEASE_ALLOW_DELETE=true`. **By default it is not set, so an expired app is stopped (scaled to 0), not removed.** Protected apps and the namespaces the machine lease reaper skips are left alone. API: `keep_for_hours` with `confirm_expiry: true` on `POST /api/v1/apps` (Admin), `POST /api/v1/apps/:ns/:name/extend`, `DELETE /api/v1/apps/:ns/:name/expiry`. See `docs/apps.md`. Unit tests against a fake API server; not run on a cluster.
- Apps page: **Undo** after a Stop, Start or Scale, as on the Workloads page.

### Fixed (unknown reads as unknown)

- Overview: the sparklines no longer record a missing reading as 0, figures that have not loaded show a dash, and node bar tooltips say "unknown" instead of "null%".
- A pod listing that fails is no longer an empty list: the daily digest names pods as unreadable, and search returns them in `unread`.
- VM compliance check: the score is `null` (unknown) and the VM is not reported compliant when no check applies, instead of scoring 100.

### Added (undo a scale, stop or start)

- Workloads page: **Undo last change** puts a Deployment's or StatefulSet's replica count back after a scale, stop or start made from Veyron, and shows what it will reverse in the "Last change" column. One step only, kept in the `veyron.io/last-change` annotation. Refused if the count has changed since. Restarts and DaemonSets have no undo. API: `POST /api/v1/workloads/:ns/:kind/:name/undo` (Write role, audited). Unit tests and the role table only; not run on a cluster.

### Added (daily digest)

- A once-a-day summary to the notification channels (alerts firing, nodes ready, machines running, unhealthy pods; unreadable parts are named, not reported as healthy). Off unless `VEYRON_DIGEST_ENABLED=1`; `VEYRON_DIGEST_HOUR_UTC` sets the hour (default 6); the last day sent is kept so a restart does not repeat it. `GET /api/v1/notification-channels/digest` previews and `POST .../digest/send` sends now (Admin); the Notification channels page has both buttons. A snapshot of now, not a 24 h history. Unit tests; see the pull request for what was tried on a cluster. See `docs/alerting.md`.

### Added (Containers page)

- Compute > Containers lists the native containers Kairon runs (`/api/v1/containers`) with status, image, node, restarts and exit code, and offers Stop, Start, Restart and Delete (confirmed). Uses the container power routes added with the workload actions. No log view: Veyron has no log source for these containers. Unit tests only; see the pull request for what was tried on a cluster.

### Added (restart, stop, start and scale from the console)

- Workloads page: Restart (rolling), Stop (scale to 0, remembering the count), Start and Scale ±1 for Deployments and StatefulSets; DaemonSets get Restart only. Pods page: Restart (deletes a pod its controller owns, so it is replaced; a pod with no controller, a static pod or a Job pod is refused). Apps page: Restart, Stop/Start and Scale buttons, and a live log panel (refreshes every 3 s) that opens by itself after a deploy. API: `POST /api/v1/workloads/:ns/:kind/:name/{restart,scale,stop,start}`, `POST /api/v1/pods/:ns/:name/restart`, and `POST /api/v1/containers/:ns/:name/{stop,start,restart}` for Kairon container Machines (API only, no console page yet; no container log route). All Write role, all audited; `kube-*`, `veyron-system` and `kairon-system` are refused. Docker, Podman and systemd-nspawn runtimes are not part of this: Kairon accepts `auto`, `container` and `vm` only. Unit tests and the role table; see the pull request for what was tried on a cluster.

### Added (break-glass access)

- `POST /api/v1/auth/break-glass` (Admin) issues a full-admin API key that expires in 1-240 minutes (default 60; `VEYRON_BREAK_GLASS_MAX_MINUTES`), needs a written reason, is audited as a high-severity event, notifies the configured channels and allows one active key per person. `GET` lists the active ones; the access review flags them `break_glass`. The key store gained minute-granular expiry. Unit tests only; not run on a cluster. See `docs/identity.md`.

### Added (credential and access review)

- `GET /api/v1/auth/access-review` (Admin only, even to read; `?format=csv` for evidence) joins the persistent API keys with the local users and their second-factor state and flags: an admin key with no namespace or route-group limit (`full_admin`), a key that never expires (`no_expiry`), a key older than `VEYRON_ACCESS_REVIEW_MAX_KEY_DAYS` (default 180, `0` off; `long_lived`), an admin with no confirmed second factor (`admin_no_mfa`) and unfinished enrolment. The flagged rows show under Settings, below the API keys. Read-only. It cannot list unused keys (Veyron does not record when a key was last used) or SCIM/SSO-only users, and says so. Unit tests and the role table only; not run on a cluster. See `docs/identity.md`.

### Added (alerts: network access left in Learn or Open mode)

- New alert `EgressPolicyStale` (warning, on a Machine) when a VM has been in Learn mode longer than `VEYRON_EGRESS_LEARN_MAX_DAYS` (default 7) or in Open mode longer than `VEYRON_EGRESS_OPEN_MAX_DAYS` (default 14); `0` turns a limit off. It shows on the Alerts page and the notification worker delivers it to the channels like any alert; it fires once (its time is when the VM became overdue) and resolves when the policy changes. Allow-list and loopback policies are never reported. Every egress write by Veyron now sets the annotation `veyron.io/egress-changed-at`; a Machine without it is dated from its creation time and the message says "at least" N days, so VMs already in Open mode for a long time alert right after this is deployed. Unit tests on fixtures only; not run on a cluster. See `docs/alerting.md`.

### Added (DR plans: backup schedule interval against the RPO)

- New readiness check `schedule_rpo` per machine: the covering schedule must back up at least as often as the plan's RPO. A backup every N minutes can lose N minutes of data, so a nightly schedule against a 4 h RPO now fails, with both numbers in the reason and what to set. With several active schedules the most frequent counts. `unknown` (never a guess) when schedules cannot be read, no active schedule covers the machine, or the schedule reports no interval. Compares the configured interval only; how long a run takes is not reported by Kairon, so the real worst case can be longer. **Upgrade effect:** a plan that was `ready` with a schedule less frequent than its RPO now fails and sends the usual "turned failing" notification once. Unit tests on fixtures only; not run on a cluster. See `docs/dr-plans.md`.

### Added (console: machine verbs in the ⌘K palette)

- Type a verb and a machine name in the palette: "restart web-01", "stop db", "snapshot web-01", also "reboot", "shutdown", "boot", "suspend" and "resume". Only verbs the machine can take right now are offered (Start for a stopped one, never Restart; none while it is busy or being deleted; only Stop while a restart is in flight) and only ones the signed-in role may use. Choosing one opens the Machines page with that machine selected and runs the same action as its button, so the confirmation for Stop and Restart, the busy checks and the snapshot rules are unchanged; the palette never calls the API itself. Verbs appear only while searching, are not pinnable and are not kept in Recent, so a destructive one is never a single key away. Tested with vitest only; not run in a browser.

### Added (console: pins and recents in the ⌘K palette)

- Star a page, machine or action in the palette (the star at the end of a row, or ⌘D / Ctrl+D on the highlighted row). Pins show first when the palette is empty, then the last eight things you opened, then the starter list. Per browser (localStorage), so nothing is sent to the server. Pins to a machine that no longer exists drop out of the list and return if it does. At 12 pins a new pin is refused with a message, so an old pin is never dropped silently. Search-only rows (ask, cluster search) are neither pinned nor recorded. Tested with vitest and, after the first deploy, in a browser on the demo host.

### Added (pluggable cloud price table)

- `src/finops/prices/{aws,gcp,azure}.json` are embedded and looked up by cloud, region and instance type (detection from the fleet view). `GET /api/v1/costs/pricing`
  gains `node_prices`, each row `list price` (with vendor URL, retrieval date and kind) or `placeholder` (the `VEYRON_PRICE_*` rates apply). Only Azure `eastus` has
  four verified entries (Azure Retail Prices API, 2026-12-20); AWS and GCP ship empty rather than guessed. Chargeback and findings still use the unit rates.

### Added (apps: drift from the applied config)

- Apps are stamped with `veyron.io/applied-hash` and `veyron.io/applied-fields` when deployed. `GET /apps` gains a `drift` field per app and
  `GET /apps/:ns/:name/drift` (ReadOnly) reports `in-sync`, `drifted` (names the owned fields that differ, never values) or `unknown`; the Apps
  page shows a Config badge. Read-only: it never fixes anything and there is no Re-apply action. Compared: replicas, image, command, args, env,
  ports, resources, security contexts of the first container. Limits: apps deployed before this are `unknown`; only Veyron-owned fields are
  compared; an HPA-scaled app shows replica drift. Tested with unit tests on fixtures only (Rust and vitest); not run on a cluster or in a browser.
  See `docs/apps.md`.

### Added (off-hours scheduler for Machines)

- Annotation `veyron.io/schedule` (`days=mon-fri;from=08:00;to=19:00;offset=330`) keeps a single Machine in a weekly window: stopped outside it, started
  in the first 10 minutes of it (a hand stop mid-window is respected). Reuses the lease reaper's protected label and skipped namespaces, `power::stop`/`start`,
  audit and notification dispatch; a notice goes out 10 minutes before the window closes (that is the only grace period). Worker is off unless
  `VEYRON_OFFHOURS_ENABLED=1`; `GET /machines/schedules` is a read-only "would do" preview. Power schedules (`/power-schedules`) already cover single
  timed start/stop and are unchanged. Limits: fixed UTC offset only (no daylight saving), no API/console to set the annotation, a Machine started by
  hand outside its window is stopped again. Unit tests on fixtures only; not run on a cluster. See `docs/machine-offhours.md`.

### Added (create form preflight)

- `POST /api/v1/vms/preflight` (Write, read-only) answers, for the create form's template/size/disk/namespace and an optional node pin: which nodes could host the
  machine and why each other node cannot (not Ready, cordoned, in maintenance, not enough free CPU or memory, pinned elsewhere), what is left of each
  ResourceQuota in the namespace (CPU, memory, machine count; exactly at the limit fits), and a monthly cost estimate only when `VEYRON_PRICE_*` rates are
  configured (otherwise "No list price"; no price is ever guessed). The create sheet shows this as a debounced advisory panel and never disables Create.
  Reuses the guided restore's node-room facts. Not evaluated: GPU, device claims, affinity, taints, labels, architecture, Kairon `MachineQuota`, custom
  instance types. Tested with unit tests on fixtures only (Rust core, role table, vitest); not run on a cluster or in a browser. See `docs/create-preflight.md`.

### Added (what-if capacity planner)

- `POST /api/v1/capacity/what-if` (ReadOnly: it only simulates) answers "can I add 20 machines of this template?" and "can I drain node X?".
  Body: `additions` (template or cpu/memory_gib/disk_gib, `count`), `drain`, `cordon`. It reuses the failover check's biggest-memory-first
  placement (`node_loss`/`assess`), with no second placer, and returns whether it fits, the blocking reason per unplaced machine, N+1 before and
  after, free capacity before and after, and a monthly cost delta. There is no embedded price table: cost is stated only from configured
  `VEYRON_PRICE_*` rates, otherwise `no_list_price`. The response lists the blind spots (affinity/anti-affinity/topology spread, device claims,
  NUMA, storage capacity). Failover check page has a "What if?" form. Not wired into the Patch Center. Tested with unit tests on fixtures and
  vitest only; not run on a cluster or against a live API. See `docs/failover-protection.md`.

### Added (apps: generate a password in the console)

- The deploy form for a catalog app with a password has a Generate button (browser CSPRNG, rejection sampling, 16/24/32 characters, shell/URL/env-safe
  alphabet). The value is visible and copyable, marked as shown once (the API never returns secrets), sent as `secret_env`, and Deploy waits until it
  is copied or ticked saved. Never stored, logged or sent to agents. Unit and markup tests only; not run in a browser. See `docs/apps.md`.

### Added (console: suggest egress rules from observed traffic)

- Network access view: "Suggest from observed traffic" shows the node's suggested rules as a reviewable table (tick, edit note, what each allows and
  what stays refused, diff against the current policy). Wide rules (wider than /16) start unticked and are flagged; loopback and already-present
  rules are dropped; a one-time warning says a compromised VM's behaviour would be copied. Applies only on the Admin's click and confirmation, which
  names any switch to allow-list. No Rust change. Tested with vitest only; not run against a real VM or node. See `docs/kairon-ops.md`.

### Added (apps: open, update, logs)

- Apps list shows each app's URL (NodePort + Ready node address, LoadBalancer address, or Ingress host) with an Open link, or says why there is
  none. `POST /apps/:ns/:name/update` (Write) pulls the image tag again and restarts the pods (refused for a digest-pinned image); agent tool
  `update_app` drafts a proposal. `GET /apps/:ns/:name/logs` (Write) returns the last lines of a pod's log, capped. No RBAC change. Tested with
  fakes only. See `docs/apps.md`.

### Added (console: SSH key when creating a machine)

- The create-machine form can generate an SSH key pair in the browser (WebCrypto Ed25519). The public key goes into the machine's cloud-init as before; the
  private key, a ready `~/.ssh/config` block and copy/download buttons stay on the page, and Create waits until the user confirms the private key is
  saved. Veyron never receives the private key. Pasting your own public key still works, and both can be used together. A browser without Ed25519 shows
  why the button is off and keeps the paste box. Tested against `ssh-keygen`; not yet checked on the deployed console in a browser.

### Added (template catalog and custom template images)

- Built-in templates: `fedora-45` (the `fedora` alias now points at it) and `opensuse-tumbleweed`. `fedora-44` stays; every other release in the
  catalog is still in vendor support, and the retired-release test now also covers `fedora-43` and `fedora-42`.
- A custom template can name a boot `image` (`registry/repo:tag` or `@sha256:` digest, no URL or path). A machine made from it boots that container
  disk with a data disk and the default cloud-init, so a user can add a distribution the catalog does not ship. The console's Content Library form
  has the field, the API and the bundle/git import validate it the same way, and without an image nothing changes.

### Fixed (containers)

- `POST /containers` without `cpus` or `memory` left `spec.resources` empty, so Kairon logged `cpu quantity is empty` every 10 seconds for the Machine
  (found on the demo host with a native Linux container). A request now gets 1 CPU and 512Mi unless it names them, the same as `kaironctl container run`.

### Added (containers on Linux)

- `POST /containers` takes `runtime` (`container`, `vm`, `auto`), `trust` and `host_network`, passed to the Machine's `spec.sandbox.oci`. With
  `runtime: container` the container runs natively on a Linux node (selector `kubernetes.io/os=linux` instead of `darwin`); the request is checked
  like Kairon's admission does (trust `dev` or `trusted` required; no ports, health check, restart cap, allow-list or HTTP proxy ports). Without
  `runtime` nothing changes. Needs a Kairon release with the new Machine fields.

### Added (app catalog)

- Deploy a popular container, or any image, as a Kubernetes Deployment from the console (**Apps**), the API (`GET /apps/catalog`, `GET/POST /apps`,
  `DELETE /apps/:ns/:name`) or an agent (`list_app_catalog`, `list_apps`, `deploy_app`, `remove_app`; the change tools draft proposals). Catalog:
  nginx, whoami, Redis, Memcached, PostgreSQL, MariaDB, MongoDB, RabbitMQ, Grafana. Generated passwords go into a Secret and are never returned.
  Pods run as the image's non-root user with every capability dropped; a custom image needs an explicit tag or digest. The API ClusterRole gains
  `create`/`patch`/`delete` on deployments. See `docs/apps.md`.

[Unreleased]: https://github.com/zyvorai/veyron/compare/v0.9.0...HEAD
[0.9.0]: https://github.com/zyvorai/veyron/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/zyvorai/veyron/releases/tag/v0.8.1
