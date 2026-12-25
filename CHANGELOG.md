# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
  four verified entries (Azure Retail Prices API, 2026-12-20); AWS and GCP ship empty rather than guessed. Chargeback and findings still use the unit rates. Stacked on the fleet view change.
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

## [0.8.0] - 2026-12-20

Cloud deployment: a multi-arch image (amd64, arm64) and a -cloud variant, chart kubeconfig, CA bundle and cluster DNS values, per-cluster kairon-node relay settings, the Fleet page, trusted proxies for the client IP, and the chart SSO redirect fix.

### Fixed (Helm chart SSO redirect env)

- Helm chart: `oidc.redirectUri` set `VEYRON_OIDC_REDIRECT_URI`, but the SSO sign-in reads `VEYRON_OIDC_REDIRECT_URIS`, so SSO stayed off. The chart now
  emits `VEYRON_OIDC_REDIRECT_URIS`. New `oidc.redirectUris` (list) is comma-joined; the old `oidc.redirectUri` still works as a one-entry list (and
  is still emitted as the singular variable). The code also falls back to the singular variable when the plural is unset; a relative value such as
  `/console` is not a valid entry, so SSO stays off. Tests: `scripts/tests/chart-oidc.test.sh` and a unit test in `src/api/sso.rs`.
  `docs/sso.md` and the chart README name the right variable.

### Added (per-cluster kairon-node relay settings)

- `VEYRON_KAIRON_RELAY_CLUSTERS_FILE` (TOML or JSON, keyed by kubeconfig context name) gives a cluster its own relay `urlTemplate`, `tokenFile`, `caBundleFile` and
  `tlsInsecure`; missing fields and unlisted clusters use the existing single pair, so nothing changes without the file. New `VEYRON_KAIRON_NODE_CA_FILE`
  trusts a private CA for the default relay. A listed cluster never falls back to the default token, an invalid file fails relay calls, and tokens are
  never logged or shown in `Debug` or errors (`RelayTarget` no longer derives `Debug`). The console WebSocket uses the same CA and TLS mode.
- Chart: `kaironRelay.secretName` and `kaironRelay.clusters` render the file as a ConfigMap (key names only) and mount the Secret. Tests: unit tests with two
  fake relays, and `scripts/tests/chart-cloud.test.sh`. Not tested against a real relay or second cluster.

### Added (multi-arch image, cloud variant, kubeconfig and CA bundle values)

- Container image for **linux/amd64 and linux/arm64**: the release workflow builds one multi-arch index per tag (QEMU only for the runtime stage; the
  Dockerfile cross-compiles the static musl binary on the build machine) and signs its digest once. Pull requests build both architectures without pushing.
  Not built or run by the author; the first real build is the pull request check.
- Image variant `ghcr.io/zyvorai/veyron:<version>-cloud` (and `latest-cloud`): the plain image plus `aws-iam-authenticator` 0.7.25, `gke-gcloud-auth-plugin` 0.5.22 and
  `kubelogin` 0.2.23, each downloaded at a pinned version with SHA256 verification, per architecture. No AWS CLI v2 (needs glibc). Select it with
  `image.variant: cloud` in the chart.
- Helm chart: `kubeconfig.existingSecret` / `kubeconfig.key` (Secret mounted read-only at `/etc/veyron/kubeconfig`, `KUBECONFIG` set), `extraCABundle.*`
  (ConfigMap or Secret joined with the system roots by an init container, `SSL_CERT_FILE` set), `image.variant`.
- Cluster DNS is auto-detected: the API takes the first IPv4 nameserver of the pod's `/etc/resolv.conf` when `VEYRON_CLUSTER_DNS` is unset (fallback `10.43.0.10`);
  also used for the resolver written into guest cloud-init. Unit-tested.
- Tests: `scripts/tests/chart-kubeconfig.test.sh` (run by `make scripts-lint`).
- docs/cloud-deployment.md: static ServiceAccount-token kubeconfig recipe, exec plugins, private CA bundle, architecture section; resolved gaps struck through.

### Changed

- Helm chart: `api.clusterDns` now defaults to empty and the chart omits `VEYRON_CLUSTER_DNS` (was `10.43.0.10`). Installs that set it are unchanged. A 0.7.1 or older image
  ignores the omission and uses `10.43.0.10`, so on a cloud with such an image set it. The EKS, GKE and AKS example files no longer set it.

### Added (fleet view, first version)

- `GET /api/v1/fleet/clusters` and a **Fleet** page (Platform menu): every kubeconfig context with active flag, reachable, apiserver version, node count and cloud,
  region, zone and instance types derived from node labels and `providerID` (`unknown` when absent). Short timeouts, 8 in parallel, 30 s cache. Read only.
  New module `cloud_detect` holds the detection. Tests: Rust with a fake kube API, label cases for EKS, GKE, AKS and unknown; frontend helper and render tests.
  Not done: per-user cluster switching, merged VM lists. Not run against a real cloud cluster.

### Added (client IP behind an ingress: `VEYRON_TRUSTED_PROXIES`)

- New `VEYRON_TRUSTED_PROXIES` (comma-separated IPs and CIDRs, IPv4 and IPv6; chart value `rateLimit.trustedProxies`). When the TCP peer is in
  the list, the client IP is the right-most `X-Forwarded-For` entry that is not itself a trusted proxy (header capped at 2 KiB and 32 hops; a
  malformed entry falls back to the peer). It keys the request rate limiter, the sign-in limiter and a new `client_ip` label on API audit events.
  Default empty: behaviour is exactly as before (peer IP, header ignored). `Forwarded` is not read. Unit tests cover spoofing, chains, IPv6 and
  the empty setting; `scripts/tests/chart-cloud.test.sh` covers the chart value. Docs: cloud-deployment, api, deploy, setura, identity, SECURITY.

### Added (cloud deployment: EKS, GKE, AKS, k3s on a cloud VM)

- New guide [docs/cloud-deployment.md](docs/cloud-deployment.md): exposing the console (NodePort 30151, `LoadBalancer`, Ingress with cert-manager),
  optional External Secrets / CSI examples, Haven sign-in with a public issuer, the Kairon relay Secret and `networkPolicy.extraEgress` across subnets,
  multi-cluster and multi-cloud limits, the amd64-only image (arm64 node pools are not supported), sizing, a verification checklist and proof levels.
  Nothing in it was run on a cloud; the offline checks (`helm lint`, `helm template`, `kubeconform`, the chart tests) were.
- Helm chart: optional `ingress.*` (class, annotations, hosts, tls; off by default), `service.annotations`, `service.externalTrafficPolicy`,
  `service.loadBalancerSourceRanges` (LoadBalancer only), and `api.clusterDns` (default `10.43.0.10`). `VEYRON_API_NODE_PORT` now follows
  `service.nodePort` (default unchanged, 30151). Default renders are unchanged apart from the item below.
- Helm chart: example values `charts/veyron/examples/values-{eks,gke,aks}.yaml` (amd64 node selector, ingress or load balancer annotations, optional
  IRSA / Workload Identity blocks). Unverified on a cloud.
- Tests: `scripts/tests/chart-cloud.test.sh` (scheduling fields, PodDisruptionBudget, ServiceAccount annotations, LoadBalancer and Ingress rendering, the three
  examples with `kubeconform` when installed); run by `make scripts-lint`.

### Fixed

- Helm chart: the Deployment metadata listed the label `app.kubernetes.io/component` twice (a duplicate YAML key that strict parsers such as
  `kubeconform` reject). It now appears once.

## [0.7.1] - 2026-12-19

Sign in with Haven (ES256 ID tokens), OIDC fixes found in the end-to-end test, and the relay documentation. First release whose published image can sign in through Haven.

### Fixed (identity sign-in found in the 2026-12-19 end-to-end test with Haven)

- `VEYRON_OIDC_CLIENT_SECRET` is trimmed on every read (the sign-in flow already did; the bearer-token code exchange in `src/api/oidc.rs` did not), so a
  secret taken from a file with a trailing newline no longer makes the provider answer `invalid_client`. Unit tests for both.
- New `VEYRON_OIDC_SCOPES` (space or comma separated, default `openid profile email`, must include `openid` or the default is used) sets the scopes
  requested at sign-in. The default behaviour is unchanged.
- The kube client's WARN `Unsuccessful data error parse: 404 page not found` (an apiserver path that is not served, such as an optional CRD that is
  not installed) is hidden unless `RUST_LOG` names `kube_client`. Behaviour is unchanged; the error is still returned to the caller.
- Docs: [identity.md](docs/identity.md) says the registered redirect URI must be `<base>/api/v1/auth/sso/callback`, documents the verified Haven
  claim-mapping workaround (`veyron_group` plus `VEYRON_OIDC_ROLE_CLAIM`), the missing `groups` claim, and that signing in with Haven needs a
  release newer than 0.7.0 or a build from `main`. [install.md](docs/install.md): the image is public.

### Added (ES256 ID tokens for OIDC sign-in)

- OIDC sign-in and bearer-token checks verify ES256 (ECDSA P-256) signatures from JWKS keys with `kty` `EC`, `crv` `P-256` next to RS256, so
  [Haven](https://github.com/zyvorai/zyvor-haven) (which signs ES256) works as the provider. Uses the `jsonwebtoken` and `ring` already in
  the build; no new dependency. The key is picked by `kid` (or the single fitting key) and must itself allow the token's `alg` through
  `kty`/`crv`/`alg`/`use`; `none`, HMAC (including a token HMAC-signed with the public key) and every other algorithm stay refused. Mixed RSA and EC
  JWKS work. Discovery: an `id_token_signing_alg_values_supported` that lists neither RS256 nor ES256 now answers `idp_misconfigured`
  (a missing list is accepted as before). Issuer, audience, expiry, `nbf` and nonce checks are unchanged. Without a `kid` the bearer check now needs
  exactly one fitting key (it used to take the first RSA key).
- Docs: supported algorithms in [sso.md](docs/sso.md), "Signing in with Haven" in [identity.md](docs/identity.md) with the real redirect URI
  (`/api/v1/auth/sso/callback`, not `/console`) and the groups gap.
- Tested with throwaway P-256 keys in unit tests (valid, wrong key, tampered payload, alg/key mismatch, `none`, HS256 confusion, mixed JWKS with `kid`,
  expired, discovery list) and once against a live `haven-idp dev` ID token (ignored test). **Not tested**: a full sign-in on a running
  Veyron with a cluster, a production Haven, or other ES256 providers.

### Added (WebAuthn attestation, EdDSA and RS256)

- Passkey attestation statements are now checked: `none` is recorded as `none`; `packed` (with an `x5c` leaf certificate, or self attestation) and
  `fido-u2f` have their signature verified (leaf key read with a small DER reader, no new dependency); other formats are stored as `unverified:<fmt>`,
  never as verified. A statement that is present, of a checked format and wrong refuses the registration. The certificate chain is **not** validated to
  a vendor root and certificate validity, extensions and revocation are not examined, so the console says "attestation signature valid (chain not
  validated)". New Admin policy field `require_attestation` (default off; `PUT /auth/mfa/admin/policy`, absent keeps the value) refuses credentials without a
  checked certificate signature.
- Algorithms: EdDSA (-8) and RS256 (-257, 2048 to 8192 bit keys) for registration and assertion next to ES256. Credentials store their algorithm
  (older ones are ES256).
- A passkey sign-in now spends one login rate-limit slot for its begin and finish steps together (the single-use challenge is the key); a failed finish
  still spends another and the per-user lockout is unchanged. About five passkey sign-ins per 5 minutes instead of three.
- Console: Settings > Security shows each passkey's algorithm and attestation status, and the admin attestation switch. Tested against a software fake
  authenticator, fixed OpenSSL RS256 vectors and the RFC 8032 Ed25519 vector only: **still not verified on hardware**. See `docs/mfa.md`.

### Fixed (scoped API keys)

- Route groups: every mounted route is now classified. `restore` joins `backups`, `network-policies` and `egress` join `network`, `disks` joins `storage`; everything else stays in no group (default deny) and is listed with a reason in `UNSCOPED` (`src/api/route_groups.rs`). Identity, SCIM, discovery, remediation, content library, status page and the other Admin surfaces are not reachable by a key that carries groups. `tests/route_group_coverage.rs` fails CI for any mounted route that is neither grouped nor listed.
- `POST /cluster-blueprints/{name}/apply` compares the body namespace with a namespace-scoped key's scopes and answers `403` with the allowed namespaces. The auth middleware already denied such keys on this route; this is the second lock. Fake/unit-tested (no cluster).

### Changed (OpenAPI spec comes from the router and handler types)

- `veyron api-spec` and `GET /api/openapi.json` now emit a real OpenAPI 3.0.3 document (sorted, deterministic, with request bodies and
  `$ref` schemas; the old output was a serialized struct, not OpenAPI) covering health, machines (list, get, create, update, delete,
  start, stop, restart), snapshots (list, create, delete, restore), nodes and network attachments, plus the events and RDP operations
  that were already listed. Schemas are derived from the Rust types the handlers use (`schemars`); the `json!` answers of those
  handlers are now `src/api/contract_types.rs` structs with the same keys. No wire change.
- Rust tests compare the document with the mounted router (every path and its exact method set), with real serialized values, and with the
  checked-in `integrations/spec/veyron-openapi.json`, which is now generated (`veyron api-spec --format json --output
  integrations/spec/veyron-openapi.json --force`, then `python3 integrations/sdk/generate.py`). The Terraform provider's fake API and
  request bodies are checked against the same file.
- Fixes found by that comparison: the SDK spec was missing most `POST /vms` fields (`instance_type`, `expose`, `image`, `iso`, GPU, ...),
  the create, health and restore results, snapshot `consistency`/`require_quiesce`, node `age`/usage fields, the 202 restart answer, `PUT
  /vms/:ns/:name`, `POST /snapshots`, nodes and NADs. SDK `health_check()` and `restore_snapshot()` now return typed results.
  The Terraform fake lacked `internet` on create and `name`/`namespace` on NAD delete. See docs/sdks.md.

### Added (custom template store and apply rollback)

- Server-side custom templates (ConfigMap `veyron-templates`): `GET/POST /custom-templates`, `GET/DELETE /custom-templates/:name` (writes
  Admin, SOC audit events), validated like a bundle's template file (unknown fields refused); built-in names cannot be used or shadowed.
  A custom template is a size preset with no boot image (blank disk). Promoting a template draft from a bundle or git sync now stores
  it as a custom template (it answered 501 before). `POST /vms`, blueprint plans, `GET /templates`, `veyron template-list|show|create|delete`
  and the console (Content library > Templates, machine-create picker) show them, marked custom. `veyron create --template <custom>` is not built.
- Blueprint apply records (last 20 per blueprint) with the name and UID of each machine created, and an explicit rollback of a failed
  apply: `POST /cluster-blueprints/:name/apply/:id/rollback` (Admin; dry run by default listing exactly what would be deleted; a real run
  needs that plan's hash and the typed phrase). Only machines recorded as created by that apply, with the same UID and the apply's
  label, are deleted; nothing that existed before is touched; no automatic rollback. `veyron blueprint-applies|blueprint-rollback`,
  console Roll back button. Tested with fakes (fake creator and deleter), not verified on a live cluster. See `docs/content-library.md`.

### Fixed (content library follow-up)

- The runtime image now includes `git` (`Dockerfile` alpine stage and `Dockerfile.deploy`), so git template sync no longer answers 501 on a freshly built image. The alpine build checks `git --version` and the https remote helper. The git subprocess path itself is still unrun against a real git server.
- Console: the Trusted keys tab no longer says exporting and signing bundles is not built (it is: Export tab plus `bundle-keygen` and `bundle-sign`).

### Added (discovery migrate jobs and Hyper-V)

- `discovery-migrate` (real run) is now a tracked job: a record in a ConfigMap (id, plan hash, per-VM state
  pending/running/done/failed/skipped, timestamps, actor) worked through by a background task, one VM at a time. `POST /discovery/migrate`
  answers 202 with the job; `GET /discovery/jobs`, `GET /discovery/migrate/:id`, `POST /discovery/migrate/:id/abort` and
  `POST /discovery/migrate/:id/resume`. Abort stops before the next VM and never deletes a Machine already created. A job found
  `running` at API start is marked `interrupted` and is never resumed automatically; an operator resumes it. One active job per
  source (409), the last 20 jobs are kept. CLI: `discovery-migrate-status|abort|resume`; console: a job panel with progress.
  Dry runs are unchanged. Assumes one veyron-api replica.
- Hyper-V sources can now be tested, scanned and planned: WinRM over HTTPS with Basic authentication, running one fixed read-only
  `Get-VM` PowerShell script (no request text is ever put in a script). Tested against a fake WinRM host, **not verified against a
  real Hyper-V host**. NTLM, Kerberos and plain HTTP WinRM are not supported.

### Added (multi-hypervisor discovery)

- Register vCenter (7.0 U2+, REST) and Proxmox VE (API token) sources, scan their inventory, plan a migration and create Machines
  through the existing h2kvm import path. Sources are a ConfigMap plus a write-only Secret; HTTPS only, TLS verified by default
  (a per-source CA, or an explicit and audited INSECURE opt-out), private addresses refused unless allowed per source.
  Hyper-V registers but scanning answers 501 (not implemented). Everything under `/discovery` is Admin.
  `veyron discovery-*` commands and Compute > VM discovery in the console. Dry run by default; a real run needs the reviewed
  `plan_hash` and a typed phrase. Tested with fakes only, not against a real hypervisor. See `docs/multi-hypervisor-discovery.md`.

### Added (Terraform provider)

- `integrations/terraform-provider-veyron/`: a Terraform provider (Go, `terraform-plugin-framework`) with resources `veyron_machine`
  (create, hot-plug cpus/memory, power on/off, import, delete) and `veyron_network_attachment` (Multus NAD), and data sources
  `veyron_machine`, `veyron_machines` and `veyron_nodes`. Auth by bearer token (`VEYRON_TOKEN`, sensitive, never logged), `VEYRON_URL`,
  optional CA bundle; `insecure` is off by default. Create waits for Running and ready by default and says plainly when it times out.
  Deletes are refused until `deletion_protection = false`, because the API has no server-side dry run for them. No API change.
  Tested against an in-memory fake of the API under a real terraform/tofu binary, not verified against a live Veyron. Not published
  to a registry. See the provider README.

### Added (Patch Center and upgrade pre-check)

- Patch Center, plan-only: `GET /patch-center/status` (what is patchable per Machine, why a Machine is gated, last guest read; a
  guest that was never read is `unknown`), `POST /patch-center/machines/:ns/:name/check` (read-only read of pending updates through
  the guest-exec relay: apt, dnf, yum, zypper; kept in the ConfigMap `veyron-patch-state`), `POST /patch-center/plan` and
  `POST /patch-center/machines/:ns/:name/plan` (waves, rollback snapshot first, maintenance-window hint, plan hash).
  `POST /patch-center/apply` is Admin and answers 501: nothing patches a guest. Windows guests are gated.
- Upgrade pre-check: `GET /upgrade-check?component=k3s|kairon|veyron` runs read-only checks (node readiness, version skew, capacity to
  drain a node, recent backups, PodDisruptionBudgets and MachineDisruptionBudgets, CRD versions, pending migrations), each pass, fail
  or unknown with a reason and numbers, and a go / no-go verdict. `veyron patch-status|patch-check|patch-plan|upgrade-check` and an
  Operations > Patch Center console page. New RBAC: get and list on `policy/poddisruptionbudgets`. Tested with fixtures; not verified on
  hardware. See docs/patch-center.md.

### Docs

- Install guide restructured: the release binary (tested in a clean-room run) comes first, then the in-cluster install with the private-image reality and pull-secret steps, then the bare-server installer; a which-path table; how Veyron connects to Kairon; AI setup; uninstall.
- New: upgrade and rollback guide, multicluster (Clusters page) guide. Secrets are no longer passed on command lines in the examples. Troubleshooting covers the 503 without an API key, the 401 on /healthz, the self-signed certificate and ImagePullBackOff. The GuestKit pin is read from the workflow instead of copied.

### Added (remediation: maintenance windows and per-rule limits)

- The remediation engine consults the maintenance-window policy before a restart, start, repair or scale. Advisory: it acts and the decision carries a
  warning. Enforce: outside an open window the action is `deferred` ("deferred: outside maintenance window"), not a failure, not counted by the
  breaker or the rate limits, and retried while the signal persists. Unreadable windows defer in enforce mode. Dry run and preview record what they
  would defer. `notify` and approval proposals are not held back.
- Rules take optional `max_per_hour` and `breaker_failures` (validated 1-100; `cooldown_secs` already existed per rule). A rule breaker switches only that rule
  off. Defaults unchanged. Console Remediation page shows deferred decisions, warnings and the per-rule limits; `remediation-rules` lists them.
  Tested against a fake cluster and a fake clock; not verified on hardware. See docs/remediation.md.

### Added (Python and Go SDKs, Ansible collection)

- `integrations/sdk/generate.py` turns `integrations/spec/veyron-openapi.json` (a hand-written snapshot, because `src/api/openapi.rs`
  does not cover machine lifecycle or snapshots) into typed Python and Go clients; `--check` detects stale output.
- Python SDK `veyron_sdk` and Go package `veyron`: bearer token from an argument or `VEYRON_TOKEN` (never logged), timeout, GET-only
  retry with backoff, CA bundle, typed errors. 23 pytest and 11 `go test` cases against a fake server.
- Ansible collection `zyvorai.veyron` 0.1.0: `veyron_machine` (present, absent, started, stopped), `veyron_machine_info`, `veyron_snapshot`;
  check mode reads only; idempotent. 22 unit tests, `ansible-test sanity` clean apart from the GPLv3 header exception. Nothing is published.
  Tested against a fake API, not verified against a live Veyron. See docs/sdks.md.

### Added (identity: SSO button, sessions, SCIM)

- Console sign-in page shows "Sign in with <provider>" when OIDC is configured (`VEYRON_OIDC_REDIRECT_URIS` is new and required): authorization
  code flow with PKCE, state and nonce in a sealed HttpOnly cookie (CSRF defence on the callback), redirect-URI allow-list, console-only
  post-login target (no open redirect), ID token checked for RS256 signature, `iss`, `aud`/`azp`, `exp`/`nbf` and `nonce`, role from a group claim
  with least-privilege default (`VEYRON_OIDC_DEFAULT_ROLE`, `deny` supported). Client secret stays on the server. Tested against a fake provider
  only; not verified against a real IdP.
- Sessions: every sign-in is recorded (ConfigMap `veyron-sessions`, no token values); `GET /auth/sessions`, `DELETE /auth/sessions/:id`,
  `POST /auth/sessions/revoke-user`, `POST /auth/sessions/revoke-all` (dry run with plan hash, then confirm), CLI `sessions` and `session-revoke`,
  SOC audit events. A revoked session is rejected on its next request. Sign-in now fails with 503 if the session store cannot be written.
- SCIM 2.0 at `/scim/v2` (Users, Groups, ServiceProviderConfig, ResourceTypes, Schemas; GET/POST/PUT/PATCH/DELETE, filter `eq`) behind a dedicated
  token (hashed, shown once, rotate/revoke from Settings, `GET/POST/DELETE /auth/scim-token`, CLI `scim-token`). The token reaches `/scim/v2` only
  (403 elsewhere); deprovisioning disables the user and revokes their sessions. Not verified against a real provider. See docs/identity.md.
### Added (change approvals and maintenance windows)

- Maintenance windows (`/maintenance-windows`, ConfigMaps): recurring (weekdays, start, duration, IANA time zone with daylight
  saving) and one-off, scoped by namespace, machine label and node; `GET /maintenance-windows/check` answers "is a change allowed
  now?" with the open and next window. A policy, **advisory by default** (nothing refused, `X-Veyron-Maintenance-Warning` header),
  or `enforce`: stop, delete, migrate (single and batch), guided restore start and node fence answer 409
  `OUTSIDE_MAINTENANCE_WINDOW` with the next window. New dependency `chrono-tz`.
- Change approvals (`/change-requests`): file a stop, delete or migrate of one machine with a reason, optional planned window and
  expiry; a different Admin approves or rejects (no self-approval); execute is a dry run by default and re-validates a preview hash,
  the planned window and the window policy, then needs `EXECUTE <id>`. Audit events and notification-channel messages for every step,
  expiry by a leader-guarded worker (`VEYRON_CHANGE_SWEEP_SECS`). Restore, fence, batch migration, bulk and drain actions are listed
  as not implemented (501). CLI `change-request`, `change-list`, `change-approve`, `change-reject`, `change-cancel`,
  `change-execute`, `window-list`, `window-create`, `window-delete`, `window-check`, `window-policy`; console Operations > Change
  approvals and Maintenance windows. Removed the unwired in-memory `change_approval` module; the TUI Approvals view no longer shows
  recent activity as pending change requests. Tested against a fake cluster only, not verified on hardware. No new RBAC. See
  docs/change-approvals.md.
### Added (content library)

- Content library: signed template and blueprint bundles (JSON, manifest with per-file SHA-256, detached ed25519 signature) are verified
  against trusted keys kept in the cluster and imported as drafts only; path traversal, oversized and unknown content are refused;
  unsigned or unknown-key bundles need an Admin to allow unsigned with the bundle name typed. Cluster blueprints and profiles move from
  local files to ConfigMaps (`/cluster-blueprints`, `/cluster-profiles`; the CLI `blueprints`, `blueprint*` and `deploy` use them and
  hint at `blueprint-import-local`); applying a blueprint is a dry run with a plan hash unless confirmed. Git template sync pulls
  `templates/` and `blueprints/` over https (SSRF guard, no credentials, pinned to a commit) as unsigned drafts through the `git`
  binary, which the current image does not include (sync answers 501 there). Console: Compute > Content library. No new RBAC.
  Tested with fakes, not verified on a live cluster. Export and signing of bundles and cluster profile CLI commands are not built.
  See docs/content-library.md.
### Added (content library follow-ups)

- Cluster profiles in the CLI (`profiles`, `profile`, `profile-create`, `profile-edit`, `profile-delete`, `profile-import-local`) and a Profiles
  tab in the console; blueprint edit (`PUT /cluster-blueprints/:name`, audited with before and after digests) and a read-only validate
  (`POST /cluster-blueprints/:name/validate`), CLI `blueprint-edit` and `blueprint-validate`, console editor; bundle export
  (`POST /content-library/export`, Admin, unsigned, profiles travel as `profiles/<name>.json`) with client-side signing: `bundle-keygen`
  (private key file mode 0600, never overwritten, only the public key printed) and `bundle-sign`. The server never sees a private key.
  Tested with fakes, not verified on a live cluster. `git` is still not in `Dockerfile.deploy` (git sync answers 501 there). See
  docs/content-library.md.
### Added (compliance frameworks)

- PCI DSS, HIPAA and SOC 2 technical-controls checks (they used to be "not implemented" cluster-wide): each framework is a list of controls
  that map to 14 automated checks (encryption at rest, RBAC, audit hash chain and retention, SIEM forwarding, TLS, SSO, API key expiry,
  backup recency, network policy, egress, secrets in Machine definitions, image provenance) or are manual with guidance and never passed.
  Results are pass, fail, manual or not applicable with evidence and remediation; the score counts automated controls only and the manual
  count is shown apart. `POST /compliance/runs`, `GET /compliance/frameworks|runs|runs/:id[?format=csv]`, waivers (`/compliance/waivers`,
  admin; reason, approver, expiry, SOC audit event), history in ConfigMaps (newest 20 per framework), CLI `compliance-run`,
  `compliance-report` (now the stored cluster report; the per-VM `compliance-report <vm>` was removed), `compliance-waive`,
  `compliance-frameworks`, and Security > Compliance frameworks in the console. Not an audit or a certification; the requirement-to-check
  mapping is Veyron's own. No new RBAC. Unit tested against fake clusters; not run against a live cluster. See docs/compliance-frameworks.md.
### Added (SLA and status page)

- SLA dashboard from the Time Machine recording: availability per tenant, machine group and machine over 24h, 7d and 30d with
  the coverage shown next to every number, gaps reported as "no data" (never up or down), a window longer than the recording
  said so, figures under 50% coverage never judged, targets per group and tenant (ConfigMap `veyron-sla-targets`, admin to
  change), a breach list and error-budget burn. `GET /sla/report`, `GET/PUT /sla/targets`, `veyron sla-report|sla-targets|sla-target-set`,
  Operations > SLA. SLOs (the live view) is unchanged.
- Status page builder: components mapped to a machine, group or tenant, incident notes and manual overrides whose who/when
  the server stamps; off by default; publishing needs an admin, the previewed plan hash and the page title typed in full.
  `GET/PUT /status-page`, `POST /status-page/preview|publish|unpublish`, `PUT/DELETE /status-page/components/:id/override`
  (all admin), `veyron status-page-*`, Operations > Status page with a preview.
- Two unauthenticated read-only routes, `GET /api/v1/public/status.json` and `.html` (404 until published): only the page title,
  description, each component's name, status and last update and each incident's title and text; every value escaped, a
  locked-down CSP on the HTML, a 15 second cache and a 120 per minute cap on top of the per-address limiter. The auth bypass
  is exactly those two paths, GET/HEAD, and is tested in `tests/role_matrix.rs`. The security-headers middleware now keeps a
  Content-Security-Policy a handler sets. No new RBAC. Unit and mock-cluster tested; not run on a live cluster or exposed
  publicly. See docs/sla-status.md.
### Added (remediation engine)

- Closed-loop remediation with a kill switch (mock-only, not verified on hardware): rules (ConfigMaps) turn a health score, phase or alert
  held for N minutes into one allow-listed action (restart, start, the guided-repair step, an existing autoscaler policy, notify; never
  delete, fence or migrate). Off by default, then dry run, then live (typed confirmation). Per-rule enable, protected machines and
  namespaces, per-machine and global hourly limits, cooldown, max concurrent, circuit breaker (also trips when an action did not improve
  the signal), idempotency keys so a restarted API never repeats an action, optional approval mode through AI proposals, a SOC audit event
  and a bounded history for every decision. `GET /remediation/status|decisions|rules` (ReadOnly), `POST /remediation/dryrun` (Write),
  `POST /remediation/kill|enable`, `PUT /remediation/config`, `PUT|DELETE /remediation/rules/:name` (Admin), CLI `remediation-status|rules|
  dryrun|enable|kill`, Operations > Remediation. Runs in the snapshot-scheduler Lease loop. No new RBAC. See docs/remediation.md.
### Added (MFA)

- Second factor for console sign-in: TOTP (RFC 6238) with a QR code and `otpauth://` URI shown once, 10 single-use recovery codes
  (salted hashes), per-user lockout after 5 wrong codes, TOTP replay protection and constant-time comparison. Admins can require MFA for
  roles (default off; users in a required role enrol at their next sign-in, so nobody is locked out; admins cannot require it for `admin`
  without having it themselves). Admin reset is a dry run until `confirm` is the username. SOC audit events for enrol, failure, lockout,
  recovery use, removal, policy and reset. `veyron mfa-status` / `mfa-reset`, Settings > Security. Applies to password sign-in only: API keys,
  SCIM/automation tokens and SSO are not affected. State in the `veyron-mfa` Secret (no new RBAC). TOTP seeds are sealed at rest
  (AES-256-GCM, key from `VEYRON_MFA_KEY` or the `veyron-mfa-key` Secret); an unreadable MFA store fails closed (503), never "no MFA";
  recovery codes are 16 characters. WebAuthn / passkeys (ES256, attestation not verified) are built but **not verified on hardware**:
  tested only against a software fake authenticator, off until `VEYRON_WEBAUTHN_RP_ID` / `VEYRON_WEBAUTHN_ORIGINS` are set, server-side
  single-use challenges, origin and rp id checks, signature counter. Verified sign-in records a revocable session like a password sign-in.
  See docs/mfa.md.

### Added (state backup)

- Veyron configuration backup and restore: `GET/POST /state-backup`, `POST /state-backup/preview`, `POST /state-backup/restore`, CLI
  `state-backup` and `state-restore` (passphrase from an environment variable or a prompt, never an argument), and Settings > Backup and
  restore. An allow-list of ConfigMaps; Secrets (channel secrets, API key records, users) only with a passphrase, sealed with AES-256-GCM
  and Argon2id. Per-object SHA-256 in a manifest (a changed bundle is refused). Restore needs the preview hash and a confirmation,
  creates and updates only, skips objects changed since the backup unless `overwrite`, never replaces an existing API key, and writes a
  SOC audit event with counts. `ring` is now a regular dependency (already in the lock file). See docs/state-backup.md.
### Added (Time Machine)

- Cluster flight recorder: a leader-guarded loop (`VEYRON_TIMELINE_INTERVAL_SECS`, default 300, 0 disables) stores
  compact diff frames of machine phase, node, size, conditions, restarts, health score, node Ready state and events in
  size-capped ConfigMap chunks (7 days, 8 MiB by default). `GET /timeline/frames`, `/timeline/at`, `/timeline/diff`,
  `/timeline/machines/:ns/:name` (ReadOnly), `veyron timeline-diff|timeline-at|timeline-machine`, and an
  Infrastructure > Time Machine console page. Gaps in the recording are shown, never interpolated. No new RBAC. Logic
  unit-tested with a fake store and clock; not run against a live cluster. See docs/timeline.md.
### Added (guided restore)

- Guided restore into a NEW Machine from a Complete backup or a ready disk snapshot: `POST /restore/preview` (what is created,
  what exists, blockers, warnings, a preview hash), `POST /restore/start` (needs the hash, re-runs the preview on the server and
  answers 409 with the fresh preview on any blocker or a changed hash), `GET /restore/runs[/:id]` with phases and timestamps,
  best-effort abort, SOC audit events and a notification through the notification channels when it ends. CLI `restore-preview`,
  `restore-start --preview-hash`, `restore-status`, `restore-abort`; console Storage and network > Guided restore. Never in place,
  never unattended. Tested with fakes; not verified on hardware (see docs/guided-restore.md).

### Added (fleet reports)

- Failover check: `GET /failover/headroom`, `veyron failover-check`, console page. Says whether each running machine
  could restart if a node failed, and why not. Read-only; logic verified with fixtures, not on a multi-node cluster.
  Needs read access to PersistentVolumes (added to the manifests, chart and deploy script).
- Protection report: `GET /reports/protection` (JSON or CSV), `veyron protection-report`, console page.
  See docs/failover-protection.md.

### Added (disaster recovery)

- DR plans: a named set of machines with RPO and RTO targets, a start order (tiers, wait for ready, post-check lines)
  and the backup source, kept in a ConfigMap. `GET/POST/PUT/DELETE /dr/plans`, `GET /dr/plans/:name/readiness`
  (pass, fail or unknown per machine, with reasons and numbers), `POST /dr/plans/:name/test` (a restore test into
  throwaway `drtest-<plan>-<n>` copies that measures the real time to ready and deletes them; dry run by default,
  admin, plan name typed to confirm), `GET /dr/plans/:name/runs`, `GET /dr/plans/:name/runbook` (failover and failback
  checklists; plan-only, nothing is executed). `veyron dr-plan-*`, `dr-readiness`, `dr-test`, `dr-runs`, `dr-runbook`,
  a console page, and a notification when a plan's readiness turns failing. Not run on a live cluster yet. The unwired
  in-memory `src/dr/` module was deleted. See docs/dr-plans.md.

### Added (fleet operations)

- Machine groups (a label selector and/or machine names, kept in a ConfigMap) with bulk start, stop, restart, snapshot
  and delete: dry run by default, the group name typed to confirm stop/restart/delete, a result per machine, a
  concurrency cap and an audit entry per machine. `GET/POST/PUT/DELETE /machine-groups`, `POST
  /machine-groups/:name/actions/:action`, `veyron mgroup-*`, and a console page. `GET /machines/compare` and
  `veyron machine-compare` show two to four machines side by side. See docs/machine-groups.md.

### Added (balancer)

- DRS-style balancer: `GET /balancer/status`, `GET /balancer/suggestions`, `POST /balancer/suggestions/:id/apply`
  (dry run by default, confirm with the id), `POST /balancer/settings` (mode off/suggest/auto, threshold, cooldown,
  hourly cap, exclusions), an `auto` worker (one move per cooldown, stops on failure, SOC audit events),
  `balancer-status/suggest/apply/settings` CLI commands and an Infrastructure > Balancer console page. Logic
  verified with fixtures, not on a multi-node cluster; on one node it reports nothing to balance. See docs/balancer.md.

### Added (VM autoscaler)

- Autoscaler policies for a MachineSet (replicas between bounds) or one Machine (hot-add CPU and memory, never shrink), driven by
  Prometheus utilisation and UTC schedule windows, with cooldown and step limits. Dry-run by default; enforce mode applies, writes a
  SOC audit event and notifies the channels. API `/autoscaler/*`, CLI `autoscale-*`, console page VM autoscaler, [docs/autoscaler.md](docs/autoscaler.md).
  Replaces the unwired in-memory `autoscaler` module and the HPA-listing route. No trend/predictive scaling; with no utilisation source, evaluate says so.
### Added (machine leases and health)

- Machine leases: `veyron.io/expires-at` (and `veyron.io/lease-action`, stop by default) on a Machine; a reaper in the
  leader-guarded loop stops it after the time, audits it and notifies the notification channels. It never acts on
  machines labelled `veyron.io/protected` or in namespaces named in `VEYRON_LEASE_SKIP_NAMESPACES`; deleting needs
  `VEYRON_LEASE_ALLOW_DELETE=true` and an admin. `GET /machines/leases`, `PUT/DELETE /machines/:ns/:name/lease`,
  `POST .../lease/extend`, `veyron lease-set/show/extend/clear`, a console page and a Lease ends column.
- Machine health score 0 to 100 with reasons and repair suggestions that only point at existing actions:
  `GET /machines/health`, `veyron machine-health`, console page. See docs/machine-leases-health.md.
### Added (batch migration)

- Batch live migration: dry run with per-Machine verdicts and target capacity, a plan hash that must be confirmed (409 when the
  fleet changed), a concurrency limit, abort, a record in the cluster that a restarted veyron-api resumes, and a rollback record
  per Machine. API `/migrations/batch`, CLI `migrate-batch-plan|run|status|abort`, console Compute > Batch migration. Tested against a
  fake cluster only; not verified on hardware (see docs/migrate-batch.md).

### Added (node fencing)

- Manual node fencing for a dead or unreachable node: `GET /fencing/nodes` (Ready condition, time NotReady, machines with restart
  priority and whether each could restart elsewhere, local-storage machines flagged), `POST /fencing/nodes/:node/plan` (dry run, plan
  hash), `POST /fencing/nodes/:node/fence` (needs the plan hash, the typed `FENCE <node>` and the attestation `node_is_powered_off`;
  Admin) and `POST /fencing/nodes/:node/unfence`. Cordons and marks the node, then restarts machines elsewhere in
  `veyron.io/restart-priority` order using Kairon's own fence primitive (the change `kaironctl fence` makes). Progress is a ConfigMap a
  restarted veyron-api resumes; every step is a SOC audit event and the main ones notify the channels. Fencing the only node is
  refused. CLI `fence-status|fence-plan|fence-apply|unfence`, console Compute > Node fencing. Tested against a fake cluster only; not
  verified on hardware (see docs/node-fencing.md).

### Added (alerting)

- Notification channels (SMTP, Slack, Teams, PagerDuty, signed webhook) with a delivery worker that sends
  `alert.triggered` / `alert.resolved`, a test send (`channel-test`, `alerts-test`, `webhook-test`, console Send test),
  and a console page. Secrets live in Kubernetes Secrets. Targets must be https and public unless an administrator sets
  `VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true`. `alerts-create/list/active` now use the cluster, not a local file.
  See docs/alerting.md for what is verified.

### Fixed (command line)

- `veyron create` takes `--backend`, `--network`, `--netns` and `--image-path` (and a `runtime:` block in `--from-file`
  configs) and writes them into the Machine. flux-vm and firecracker with the default `user` network are refused at
  create time with the flags to add, instead of failing in phase Error. A top-level `backend:` in a VM config is now an
  error in `validate` and `create -f` (it used to be accepted and ignored).
- `status` shows the controller's message and backend (why a VM is in Error); `ssh` explains a link-local (169.254.x.x)
  guest address instead of hanging; `logs` on a VM that is not running says so; `start`/`stop` say "already running" /
  "already stopped".
- `backup-create` and `compliance-check` on a wrong VM name print the `veyron ls` hint, not the raw API error; `ls` in a
  namespace that does not exist says so; `--kubeconfig` and `--config` work after the subcommand;
  `api-key-delete` and `profile-delete` without `--yes` ask for `--yes` on a non-terminal; `api-key-create` says where the
  pepper comes from; `disk-script` and `gitops-export` usage lines show `-f/-d`.
- Commands that keep state in files on the CLI host (tenants, users, roles, groups, alerts, automation rules) say it is
  local to that host and not visible to the console or API.

### Changed (state moves into the cluster)

- `tenants-*`, `users-*`, `roles-*`, `groups-*`, `automation-*` and `workflow-*` no longer keep JSON on the CLI host.
  Tenants use the API's tenant ConfigMaps (`tenants-create` now also creates namespace `tenant-<name>` and its
  ResourceQuota, like `POST /tenants`; `--no-namespace` skips that), users are console accounts (`users-create` asks for
  a password), groups, automation rules and workflows are ConfigMaps in `veyron-system`. The console has a Security,
  Tenants and groups page, and the API has `/groups`, `/roles`, `/automation/rules`, `/automation/workflows` and
  `POST /auth/users/:username/role`.
- New delete commands: `users-delete`, `groups-delete`, `groups-remove-user`, `automation-delete`, `workflow-delete`,
  `quotas-delete`.
- Roles are the three the server enforces (readonly, write, admin); `roles-create` fails because a custom role would
  grant nothing. A group's role is recorded, not applied.
- Automation rules and workflows are plan-only: stored and shown with `engine: plan-only`, never executed. `…-run`
  fails (HTTP 501). `workflow-create` copies a built-in template (`--template` is required). The test-only
  `WorkflowExecutor::execute`, which reported every step as done without running it, is removed.
- `veyron migrate-local-state [--dry-run]` uploads tenants, groups and rules from the old local files and renames the
  files to `*.migrated-<time>`; accounts, custom roles and rules with actions cannot be held by the server and are
  listed and kept in the renamed file.

## [0.7.0] - 2026-12-10

### Fixed (command line)

- `veyron event-list` and `event-recent` listed in `--help` but always failed with "the CLI has no event source". They
  now show the namespace's events, newest first, as a table or `-o json|yaml`; `--vm` keeps one VM's events, `--limit`
  cuts the list, and `VEYRON_NAMESPACE=all` covers every namespace. `veyron version` prints the version.
- `start` and `stop` wait up to 120 s and, when a VM is slow, point at `veyron status`; `restart` shows progress and
  stops on Ctrl-C; `pause` and `unpause` explain a power-state conflict; `ssh` to a VM with no address explains NAT and
  how to expose it. `export` now includes the boot disk and the pod network, so an exported VM can be created again.
  `profiles` says its figures are for sizing, and `health` no longer scores a disk size it does not know.

### Fixed (deploy)

- `scripts/deploy-remote.sh` put the API key, JWT secret, admin password and OIDC client secret on `sudo kubectl`
  command lines, so they were written to the remote host's sudo journal and process list. Secrets are now sent
  over ssh stdin as a manifest and the Kairon relay token never leaves the remote host. If a host was deployed with
  the old script, rotate those values.

### Fixed (multi-cluster)

- The API crash-looped at start when the saved active cluster could not be resolved, for example after the
  kubeconfig it names was unmounted by a redeploy. It now logs a warning and starts on its own cluster.
- The Clusters page had no way to sync or switch clusters, and showed health "Unknown" and 0 VMs and nodes for every
  one. It now syncs each cluster on open, has Sync and Sync all buttons, and a Switch button for admins.
  A reachable cluster that only lacks Kairon shows "No Kairon" rather than "Unreachable".
- After switching clusters, open pages kept showing the previous cluster until a manual reload. Switching now reloads.
- A cluster without Kairon showed "404 page not found" or "Resource not found". It now says Kairon is not installed
  there.
- The active cluster was never remembered across restarts: it was written to the cluster just switched to, with a
  malformed label that the API server always refused. It is now written to the cluster the API started on.
- With another cluster active, a restart locked everyone out: accounts, the session key and API keys were looked up on
  the active cluster, which has none. They are now always read from the cluster the API started on.

### Fixed (AI assistant without a language model)

- Three of the four suggested questions (needs attention, idle or oversized VMs, a node running out of capacity) got
  a generic help list instead of an answer. They now reach the built-in advisors.
- "Why did my last VM fail to start?" took the word "did" for a VM name and showed a raw 404. A word is now taken
  for a VM only if a VM of that name exists.
- The note that no model is configured showed its markdown underscores as text.

### Fixed (open dialogs close when the page changes)

- A confirmation or form stayed open, still able to act, after Back, a link or an edited address moved the console to
  another page. It is now cancelled. Result notices stay.
- The create form and the console sheet close too. The create form used to come back on returning to its page.

### Fixed


- A new sandbox's **Expires in** column showed `0s`; it now shows the time left.
- After an upgrade, a console tab that was already open showed a blank page on pages not yet loaded. It now reloads
  itself once.
- Security results are no longer made up. Without a working scanner, `security-scan` and `security-assess` reported
  invented findings (such as an OpenSSL CVE) and a score; they now fail with the reason. With `VEYRON_TRIVY_URL` set,
  the CLI and `GET /api/v1/security/findings` panicked instead of scanning. A reply without a `vulnerabilities` list,
  or a scanner Copilot could not reach for the fleet, no longer reads as clean.
- `/security/findings` and `/security/posture` report `vulnerability_scan` (status and reason). `overall_score` is now
  `null` when there are no Machines or a configured scan did not cover all of them, and `score_scope` says what a score
  covers. The console shows the same.
- `security-harden`, `workflow-run`, `event-list` and `event-recent` reported work or events that never happened. They
  now fail and say so.
- `sysprep_secret` and `sysprep_config_map` were accepted and dropped: the VM came up with no answer file and no error.
  Kairon cannot attach one, so `POST /vms` now answers `422 SYSPREP_UNSUPPORTED`, and a `VMConfig` with a `sysprep`
  block is refused. Remove the fields from requests and files that set them.
- The `GPU_RESOURCE_UNAVAILABLE` message named a script that does not exist. It now points to
  `scripts/cluster/prepare-gpu-node.sh` and `docs/gpu.md`.
- A sandbox that Kairon could not start showed `starting` with no reason. It is now `failed` with Kairon's message (also
  as `message` in the API), creating it gives up after 20 s of errors instead of 4 minutes, and the Sandboxes page no
  longer promises a start in seconds.
- A restart or power cycle whose guest took longer than the 30 s request timeout to stop left the machine off. Restart
  and cold resize now run to the end whatever happens to the request, wait up to 5 minutes for the stop, and are
  finished by the next `veyron-api` if it restarts mid-way (for up to 15 minutes; otherwise reported as failed). A later
  Stop wins. `POST .../restart` and `.../resize` answer `202` with `in_progress: true` when still running, and the
  console shows progress, or the failure with a Start button.
- Other changes through the API are no longer cut off between their writes when a request times out or the client
  disconnects: the timeout (`408`) ends only the wait.
- Audit entries and logs of failed requests and power operations carry the reason.

### Added

- **Fix it from the console.** Failed and blocked states (snapshots, backups, schedules, migrations, machines in
  error, a lost FluxVM control socket, hosts, alerts, guest agent, integrations that are not set up) now say what
  happened and offer the actions that work, or the commands a person has to run. Disruptive actions ask first.
- UI for operations that only the API had: disk image imports, instance types, API keys, Atlas snapshot
  restore/clone/delete, a notification test and a machine's forks. `POST /api/v1/backup-schedules/credentials`
  (Admin) creates the labelled S3 Secret for backup schedules. Machine and migration listings include Kairon's
  `message`. See `docs/console-coverage.md`.

### Changed

- `POST /api/v1/vms/:ns/:name/freeze` and `thaw` are now **Admin** only (they were open to operators). They are
  FluxVM's host process freeze, which suspends the whole VM; they do not freeze guest filesystems.
- `POST /api/v1/vms/:ns/:name/quiesced-snapshot` now returns `409` and creates nothing unless the Machine gets a CSI
  disk snapshot, is Running and its guest agent answers. `consistency` is read from the `MachineSnapshot` status
  (`pending` at creation) instead of always `quiesced`; the `207` thaw warning is gone and default snapshot names are
  now `<vm>-snap-<time>`. Disk snapshot listings carry `consistency`.
- `app_consistent: true` on the snapshot create routes was ignored; it now applies the same refusals.

### Fixed


- Create a machine: without an SSH key you now have to confirm that no one will be able to log in (Veyron sets no
  password); sizes larger than any host are disabled and sizes that do not fit right now are marked; a new Pending
  machine says whether it has a host and that image preparation reports no progress; the drawer says "Machine".
- Linux guests are named after their machine instead of `fluxvm-vm`.


- Security findings and the posture score now judge the Kairon `Machine` itself with the Compliance page's rules
  and severities, instead of a KubeVirt-shaped projection: no more RNG findings, or missing-limits findings on
  Machines that set CPU and memory. Secure Boot, anti-spoofing and open egress are now reported; vTPM and Secure
  Boot are only judged on backends that support them. A failed Machine list is an error, not a score of 100.
  `detected_at` is removed (it was the time of the request). The compliance advisor uses the same controls.
- The Compliance "What was checked" table no longer marks every row "Runtime error".

- FluxVM's temporary `fluxvm-before-restore-*` snapshots no longer show up as restorable checkpoints, and Veyron
  refuses to create or restore one. A checkpoint with no memory is labelled `Checkpoint (disk only)`, not
  `Checkpoint (RAM+disk)`.
- A checkpoint restore of a Machine that is meant to be off is refused. It used to report success and Kairon then
  powered the restored guest off again.
- Disk snapshot listings report `quiesced` or `crash-consistent` from Kairon's `status.consistency`, and a required
  quiesce (`quiesced-snapshot`, `app_consistent: true`) sets `spec.requireQuiesce`, so it now fails instead of
  falling back. On an older CRD it still falls back and the reply says `require_quiesce: false`.
- **A slow checkpoint was reported as failed.** The request timed out (a bare "HTTP 408") while the node was still
  saving. Saves and restores now run apart from the request: the create and restore routes answer within 20 seconds
  with `status` `Saving` or `Restoring`, and the list shows how it ended. The record exists from the start, a second
  save or restore of the same machine is refused (409), and a save the node could not confirm shows `Unconfirmed`,
  not failed. A save that did fail now leaves a `Failed` record that can be deleted. The console follows the list
  and keeps the buttons off meanwhile.
- **Alerts did not say what they were about and outlived their cause.** `/alerts` carries `object_kind`,
  `object_name`, `namespace` and `needs_power_cycle`, and a warning backed by a condition or phase of a Machine,
  MachineSet or snapshot schedule reads `resolved` once the object recovers. The console shows the object, links
  to the machine, offers the power cycle only while it is needed, and no longer counts resolved ones.
- Deleting a failed record from its fix panel closes the panel.
- **No fix offers an action on a machine FluxVM cannot control.** Failed snapshot, backup, migration and schedule
  panels offered a checkpoint or retry that could not work. These, and the matching buttons (snapshot, checkpoint
  restore, resize, hot-plug, migrate and the like), now say it needs a power cycle first. The snapshot capability
  answer and create route refuse checkpoints for such a machine (409), and maintenance and rebalance plans do not
  move it.
- **Quiesced snapshots were not quiesced.** Veyron froze the VM's host process (not its filesystems), created the
  snapshot object and thawed before Kairon had taken the snapshot, then reported `quiesced`. Kairon's guest-agent
  freeze is now the only one used, and nothing reports `quiesced`.
- Resolving an alert now hides it until it fires again (it was recorded and ignored), and reports a failure to save.
- Cancelling a finished migration answers 409 instead of claiming a cancellation was requested.
- A paused snapshot schedule can be resumed from the console.
- The Snapshots page lists checkpoints taken outside Veyron, and they can be restored and deleted.
- Warning events about deleted Machines are no longer alerts; the incidents "critical" count skips resolved ones.
- The VM Events tab shows when each event happened, and a greyed-out Restore says why.
- A running or paused machine that FluxVM cannot control is flagged from Kairon's `RuntimeControllable=False`
  condition (needs an updated kairon-node), or from the older message and runtime-config condition.

- **Scheduled backups.** The Backups page and `/api/v1/backup-schedules` create, list and delete Kairon
  `MachineBackupPolicy` schedules (incremental and full copies to S3; experimental in Kairon). A schedule is refused
  when the Machine, its node or the named Secret cannot support it. Needs an S3 bucket, a labelled credentials Secret
  and Kairon's `node.cbtBackup.enabled=true`; changing schedules needs the Admin role. Backups now report their
  `backup_type` as `incremental` or `synthetic-full` where that applies, not always `full`.

### Changed

- **The machine side panel's "Open full page" link sits under the title**, so it is visible on short windows. A
  snapshot's panel links to its machine's Protection tab, and Restore is disabled unless the snapshot is Ready.
- **Open on a machine goes to its page.** From Overview, the bell, search and the topology diagram a machine now
  opens on its own page, on the Events tab when it is failed, degraded or still provisioning. The right-click menu
  on the machine list gained Open.
- **VM usage comes from Kairon, and only what Kairon measures (API and CLI behaviour change).** The collector looked
  for KubeVirt launcher pods and read 0% on every Machine. It now reads `status.resourceUsage`: CPU averaged since the
  VM started, host memory and disk byte totals. Guest memory %, disk and network rates, IOPS, latency, p50/p95/p99,
  performance scores and flame graphs are `null` or empty, no longer estimated from one sample. The metrics timeline
  queries `kairon_machine_resource_usage` and says why it is empty (`unavailable_reason`). CPU anomalies use the
  average; memory and disk anomalies are not detected.
- **SLO figures describe right now, and only what is known (API behaviour change).** `/api/v1/slo/*` counts only
  machines meant to be running (stopped, paused, idle-suspended and deleting ones are listed under `excluded`).
  `error_budget_remaining` and `budget_consumed_percent` are percentages of the error budget (0-100, with
  `budget_overspent`), `window` is `now`, and `burn_rate` is `unavailability / (1 - target)`. `burn_rate_1h`,
  `burn_rate_24h` and `projected_exhaustion_hours` are always `null` because no history is recorded. `current` and
  the budget fields are `null` with status `no_data` when nothing is eligible; burn-rate statuses are now `met`,
  `at_risk`, `breached` or `no_data`; `service` is `kairon-machines`. The incident timeline's SLO row follows the
  same rules.

### Fixed

- **Tenant quotas now apply to resizes.** CPU, memory and GPU were checked only on create and clone. Resize,
  hot-plug (API, console, copilot plans, CLI) and YAML edits that grow a VM in a tenant namespace are now checked
  too and answer 409 when over budget. `kubectl` and other writers outside Veyron are still not covered.
- **Forecasts, heatmap and health scores no longer show made-up numbers (API behaviour change).** Forecasting returns
  current figures only (`predicted_value`, `confidence`, `trend`, `estimated_breach` are `null`). The heatmap uses
  metrics-server node usage; disk and network are `null`. `health_score` on the home and fleet-health APIs is `null`,
  `health_label` just names the state, and VM Doctor gives no score. The TUI shows "Not available" where it drew CPU,
  memory, disk and network from the share of running VMs.
- **`start: false` on `POST /vms` was ignored** and the VM booted. It is now created stopped, which also covers the
  console's template "clone", AI and MCP create proposals, and model servers (labelled before their first boot).
  `started` and `message` now say whether the VM was created running, so a request that omits `start` reports
  `started: true` (it always booted).
- **Egress rules without a mode are read as an allow-list, as Kairon enforces them.** Veyron reported such a Machine as
  isolated (`loopback`) while Kairon let the listed destinations through.
- **CLI: leaving out `--start` booted the VM anyway.** `clone`, `deploy`, `snapshot-restore` and `backup-restore`
  now create the new VM stopped unless `--start` is given, and `wizard` does when you answer "No". A checkpoint
  restore still resumes the VM in place. `create` has no such flag and still boots; it no longer prints `Stopped`.
- **Network access: a bulk change needs an explicit selection.** With nothing selected the console
  used to target every VM shown. VMs are now ticked individually or with "Select all shown",
  hidden selections block the change until shown or unselected, and a preview is discarded when
  the selection, the VM list or the server's answer changes before Apply.
- A failed machine list on the SLO routes returns `502` with the reason instead of looking like an empty cluster.
- Leftover KubeVirt/virtctl wording in the console, API responses, CLI and TUI; the endpoint catalogue no longer
  lists guest freeze/soft-reboot or MigrationPolicy routes that the server does not have.
- **Destructive actions ask first and say what happens.** Stop and restart, cordon and uncordon, ending maintenance,
  applying a rebalance, sandbox undo and keep-one, and a lifecycle that deletes a machine are now confirmed. Backup
  restore says that it replaces the machine's disks (and so its FluxVM checkpoints) and is refused up front unless
  the machine is halted. Delete dialogs say what is kept. Clone says it copies settings, not disk contents.
- **Console self-healing "Run now" looks in every namespace** (it only looked in the server's own) and names the
  machines it could not restart. Accepted requests are no longer reported as done.
- **DR & Velero no longer runs for real under a "dry run" label.** The page sent `dry_run: true`, the API ignored it
  and created the Backup or Restore. The API now refuses `dry_run: true` without creating anything, and the page says
  that its actions are real, shows whether Velero can actually store a backup, and no longer mentions failover.
- **Per-VM "internet egress" is gone (API behaviour change).** It created a policy for KubeVirt launcher pods, so on
  a Kairon Machine nothing changed while the console and the AI reported access allowed or blocked.
  `PUT /vms/:ns/:name/network/internet` answers 501 (use `/egress`), `DELETE` still removes old objects, and the
  `enable_vm_internet` / `disable_vm_internet` AI tools were removed.
- **Failures are no longer reported as success.** Guest patch and fstrim that exit non-zero in the guest answer 502,
  a failed Windows RDP script is shown as an error, a self-healing policy that could not be saved or a run that could
  not list machines answers 502, and unreadable events, disks, migrations, snapshots and SSH/RDP state say so instead
  of showing as empty or off. The KubeVirt run-strategy control and an Events tab that never fetched anything were
  removed from the console.
- **Network policy changes are administrator only (API behaviour change).** `PUT`/`DELETE`
  `/vms/:ns/:name/network-policy` (and the old `/network/internet`) now need Admin, like `/egress`, which changes the
  same thing; the `set_vm_network_policy` AI tool too.
- **The console offers only what the signed-in role may do.** Viewers no longer get consoles, sandbox destroy, threat
  hunts or self-healing controls; operators no longer get network access changes, snapshot restore, capture, image
  or orphan deletion, VM screen control or Velero restore.
- **KubeVirt wording removed** from Copilot advice, the AI and MCP instructions, a SOC detection and the Windows
  setup plan, which pointed at CDI DataVolumes and an examples folder that does not exist.
- **Backups show what they are.** The panel lists where the copy is stored, age, size, consistency and Kairon's
  message (the API dropped the message and never sent a size; it now also sends `stored_on` and `consistency`). A
  backup still being copied shows as "In progress", not as healthy, and offers neither Restore nor Run now. "Back up
  a machine" (and a new backup schedule) is a picker with nothing preselected, and the Protection tab's success message uses the full width.
- **More unknowns shown as unknown.** Network access no longer shows zero counts when the overview cannot be read,
  the self-healing switch is disabled until its policy is read (and says Failed or Unknown, which is what it
  restarts), guest commands are disabled on machines that are not running, and wide maintenance tables scroll on
  phones. A Stop submitted from the Workflow center is confirmed first.
- **Incidents about pods that are gone or have recovered are resolved.** A warning for a deleted pod, or a
  FailedScheduling or Unhealthy warning for a pod that is ready now, no longer counts as open or starts an
  investigation.
- **The notifications panel closes when the page changes.**
- **Empty states match what can be done:** Snapshot schedules offers no New where schedules cannot run, and the
  Backups hint says "Use New" once.
- **The audit trail names what was changed.** Creating a backup, snapshot and the like showed "create" as the
  resource with no namespace; the names now come from the request (only its name and namespace fields are read).

### Removed

- **KubeVirt and CDI support.** Veyron is Kairon-only: VMs are Kairon `Machine`s on the FluxVM
  runtime. `VEYRON_VM_BACKEND=kubevirt`, the CDI image routes and the KubeVirt-based monitoring
  rules and dashboard panels are gone. Older entries below describe the releases that still had
  the legacy path.

## [0.6.1] - 2026-12-07

### Changed

- **No fixed default password or API key any more (behaviour change).** A first install by the Helm chart, the deploy
  scripts or a packaged install now generates a random console password and a random API key. Existing Secrets and env
  files keep their values, so an install that uses `Admin@321` still does until you change it. The well-known value is an
  explicit opt-in for labs: `auth.labDefaultCredentials=true` (Helm), `VEYRON_LAB_DEFAULTS=1` (deploy scripts),
  `PKG_LAB_DEFAULTS=1` (packaged install). `helm template` and Argo CD cannot read the stored Secret: set `auth.apiKey`
  and `auth.adminPassword` there. Test scripts need `VEYRON_API_KEY` or the saved host file.
- `veyron api-serve` creates no bootstrap console account when neither `VEYRON_BOOTSTRAP_ADMIN_PASSWORD` nor
  `VEYRON_API_KEY` is set.
- Netra: Veyron no longer assumes a Netra key. Without `VEYRON_NETRA_API_KEY` it reads the in-cluster
  `netra-system/netra-auth` Secret; with `VEYRON_NETRA_URL` set, set the key too.
- The sign-in page has **Don't have a password?** with the command that reads the generated password, and the deploy
  scripts print that command instead of the password.

### Fixed

- Kairon backend: a VM's Security tab no longer fails with "Resource not found" (it reports Secure Boot and TPM from the
  Machine), the VM list says `veyron_managed: false` instead of omitting it, and the PVC data-disk routes answer
  `501 KUBEVIRT_ONLY` instead of 404.
- Console on phones: the menu button was outside the viewport below 430px, so no page could be navigated to; the page
  toolbar's New button was cut off.
- Console after a failed load: Mission Control no longer says "Your private cloud is ready" or "Live from your cluster",
  the console hub no longer says "No running guests", summary figures show a dash instead of 0 / Off / Out of sync, and
  DR, Gryvia, Netra, Paqtra, Monitoring, Proposals and Workflow center no longer report "Not configured" or load forever.
- Install: `deploy-all-remote.sh` warns when the node has little memory for the image build, the node preflight no longer
  counts each Intel core twice, and getting started says the Kairon image cache directory must be owned by UID 65532.

### Security

- `url` updated to 2.5.9 (RUSTSEC-2026-0592, stack overflow in `Url::origin()` on nested `blob:` URLs).
- `cargo audit` ignores RUSTSEC-2026-0600 (`.cargo/audit.toml`): it affects only the `openssl-tls` connector of
  `kube-client`, which Veyron does not compile in.

### Added

- `IPAMManager::release_allocation`: releases an allocation and decrements its pool's allocated count (releasing through
  `IPAllocation::release` alone left the pool count stale).
- `scripts/macos-server.sh`: run `veyron api-serve` on a Mac as a launchd LaunchAgent (`dev.zyvor.veyron`; `install`, `uninstall`,
  `status`, `render`). The API key stays in a mode-0600 env file that the agent sources; it is never written into the plist. Defaults to
  `127.0.0.1:5151` over plain HTTP, with `--tls-cert`/`--tls-key`/`--host`/`--port`. `scripts/test-macos-server.sh` checks it offline.
- `docs/macos-server.md`: running Veyron, Kairon and FluxVM together on one Apple Silicon Mac. The full chain has not been run end to end yet.

### Documentation

- README, deploy, getting-started, architecture and CONTRIBUTING checked against the code on `main`. Fixed: the licence badge said
  Production 1.0 (the licence is 2.0); the GHCR images `0.5.0` and `0.6.0` are published, not only `0.4.1`; the README and
  `docs/deploy.md` told readers to download v0.6.0 release binaries although the repository has no tags or releases; the GuestKit
  prerequisite (`./guestkit` at `GUESTKIT_REF`, or `../guestkit` for the remote deploy script) is now stated where the build is
  described; the CLI scope note said v0.4.1 instead of v0.6.0.

### Removed

- The `veyron::secrets` library module and the `zeroize` dependency that only it used. Nothing else in Veyron used the
  module. This breaks code that imported it from the library.

### Fixed

- A fresh clone builds again: `src/lib.rs` declared the `secrets` module, but its files were not in the repository.
  The `.gitignore` rule `secrets/`, meant for trial signing keys, had matched them; it now covers only the top-level
  `secrets/` directory.
- `IPAllocation::new` gives every allocation its own ID. Two allocations created within the same microsecond shared
  one, so adding the second replaced the first in `IPAMManager`.

## [0.6.0] - 2026-11-19

### Added

- `POST /api/v1/imports/validate`: dry-run preflight for VM imports. Reports every error and warning at once (format,
  SHA-256, URL scheme and host policy, Windows secure boot/TPM hints, missing image cache), optionally probes the URL
  for its size. See [migrate.md](docs/migrate.md).
- `DELETE /api/v1/imports/:ns/:name` and `POST /api/v1/imports/:ns/:name/retry`, plus `import_id`, `phase`, `terminal`,
  `retryable`, `retries` and `message` on every import row. `phase` is derived from the Machine status; retry recreates a
  failed import from its own spec.
- Import mapping profiles: `GET/POST /api/v1/import-mappings`, `GET/PUT/DELETE /api/v1/import-mappings/:name`. A request
  with `"mapping": "name"` maps `source.network` to a `tap`/`macvtap` attachment and `source.datastore` to a pool
  annotation; `POST /imports/validate` checks the mapping too.
- Batch and wave imports: `POST /api/v1/imports/batch` takes a JSON plan (or CSV) of up to 200 VMs with a `wave` each,
  creates them wave by wave with a concurrency cap, reports a result per VM, and skips later waves after a failure unless
  `stop_on_failure` is false. `dry_run` validates without creating. `POST /api/v1/imports/csv-to-json` converts a CSV
  plan to JSON.
- Import phase-change webhook: webhooks subscribed to `import.phase_changed` get one event per import phase change, seen
  when the import is read, retried or deleted. Import create, delete, retry and batch rows are now written to the SOC
  audit log, tagged with the `import_id` label.
- API: persistent API keys. `veyron api-key-create`, `api-key-list` and `api-key-delete` now work, backed by a
  `veyron-api-keys` Secret, with role, optional namespace scopes and expiry; admin-only REST routes
  `GET|POST /api/v1/auth/api-keys` and `DELETE /api/v1/auth/api-keys/:id`. The key is returned once and only a salted,
  peppered SHA-256 is stored (pepper: `VEYRON_API_KEY_PEPPER`, else derived from `VEYRON_API_KEY`); checks are
  constant-time; creation and revocation are audit-logged without the key. `VEYRON_API_KEY` / `VEYRON_API_KEYS` behave
  exactly as before. `api-key-create --rate-limit` is rejected (not implemented). See [api.md](docs/api.md#keys).
- SSO: `VEYRON_OIDC_ROLE_MAP` maps IdP groups to roles per namespace, deny by default. Unset, group mapping is unchanged.
  See [sso.md](docs/sso.md).

### Not included

- Durable audit export (file/JSONL sink with rotation) is a follow-up. Today audit events go to the SOC event store and
  can be forwarded with the existing SIEM exporters.

## [0.5.0] - 2026-11-17

### Added

- Helm chart: `topologySpreadConstraints` and `priorityClassName` values. A constraint without a `labelSelector` gets the
  pod's own selector labels, so spreading replicas across nodes or zones needs only `maxSkew`, `topologyKey` and
  `whenUnsatisfiable`. Both default to empty; rendered output is unchanged without them.
- Helm chart: `podAnnotations` and `podLabels` values add metadata to the API pod. The chart's selector labels cannot be
  overridden by `podLabels`. Both default to empty; rendered output is unchanged without them.
- `veyron preflight` now checks the global API rate limit (`--rate-limit`, else `api.rate_limit` from the config file): it
  warns when the limit is `0` (disabled), below 10 requests per minute or above 60000. New `--rate-limit` option to check a
  value before passing it to `api-serve`.
- API: every response now carries an `X-Request-Id` header (also on 401, 403, 429 and timeouts). A valid inbound id
  (1-64 characters of `A-Za-z0-9._-`) is propagated, otherwise one is generated. See [api.md](docs/api.md#request-ids).
- Helm chart: `extraEnv` and `extraEnvFrom` values add container environment variables and `envFrom` sources, so settings
  with no value of their own (`VEYRON_PUBLIC_HOST`, `VEYRON_OIDC_AUDIENCE`, `VEYRON_CORS_ORIGINS`, the SIEM variables, the
  kairon-node relay) no longer need a pre-made Secret. Both default to empty; rendered output is unchanged without them.
- Helm chart: `networkPolicy.extraEgress` appends egress rules to the default NetworkPolicy (DNS and the Kubernetes API
  only), so the relay, Prometheus, an LLM endpoint or Netra can be allowed without disabling the policy. Defaults to
  empty; rendered output is unchanged without it.
- `veyron api-key-list` now lists the keys configured in the environment (`VEYRON_API_KEY` and `VEYRON_API_KEYS`) with
  name, role, source and a short SHA-256 fingerprint, as a table, JSON or YAML. It never prints a secret and, because there
  is still no key store, it shows only what the process it runs in has configured. `api-key-create` and `api-key-delete`
  still fail with guidance.
- `GET /api/v1/soc/audit`: query and export the API audit trail with filters (actor, method, outcome, path, namespace,
  VM, source, Copilot plan id, RFC 3339 time window), ordering and `format=json|ndjson|csv`. Read-only over the existing
  SOC event log, same `read` role as `/soc/events`, nothing is recorded differently. CSV output neutralizes spreadsheet
  formula injection. See [soc.md](docs/soc.md#querying-and-exporting-the-audit-trail).
- `veyron preflight`: an offline audit of the configuration `api-serve` will read (API keys, `VEYRON_API_KEYS`
  parsing pitfalls, JWT, OIDC, TLS files, namespace, integration URLs, CORS, risk flags, kubeconfig). `--strict` makes
  warnings fail, `-o json` is machine-readable, secrets are never printed. New command only; nothing else changes.
  See [deploy.md](docs/deploy.md#preflight-veyron-preflight).

### Documentation

- Brought the docs in line with the code and with v0.4.1: the release and install path (checksum verification, which
  binaries are signed, why there is no container image and how to grant the GHCR package write access), `api-serve`
  flags and the `--namespace` placement, the Helm chart's gaps (relay Secret, NetworkPolicy, state namespace, AI
  defaults), the `deploy/k8s.yaml` prerequisites, the SOC audit bounds and routes, the rate-limit exemptions, and the
  role table. Removed stale text (a PR description in the enterprise guide, a non-existent `experimental` feature flag,
  a `/networks` route).

- Brought the docs in line with what is now published for v0.4.1: the container image `ghcr.io/zyvorai/veyron:0.4.1` and
  `:latest` exist (private GHCR package, so pulls need `docker login ghcr.io` or an `imagePullSecret`; cosign-signed), the
  release carries `SHA256SUMS.cosign.bundle` and an SBOM after the workflow re-run, and the `release` job needs only
  `build` (#59). Added a cosign verification example and pull-credential instructions; the Helm chart notes and the
  release process in CONTRIBUTING.md were updated to match.

## [0.4.1] - 2026-11-12

Security and correctness patch release on top of 0.4.0. Read the upgrade notes before rolling it out.

### Upgrade notes

- **`write` keys can no longer approve actions or change policies.** `POST /crds/actions/:ns/:name/approve` and every
  non-read request to `/crds/policies*` now need `admin`; `POST /crds/actions` ignores `approved` and `autoApprove` from a
  caller below `admin`. Automation that approves `VeyronAction`s or edits `VeyronPolicy`s with a `write` key must use an
  `admin` credential.
- **Login tokens issued before the upgrade carry no revocation claim.** They keep working until they expire (at most
  24 h) and are not revoked by user deletion or password reset; tokens minted after the upgrade are. A role change still
  applies only when the token expires.
- **The legacy KubeVirt console proxy now verifies the Kubernetes API certificate** against the cluster CA. Clusters with
  a non-verifiable API certificate must set `VEYRON_KUBEVIRT_WS_INSECURE_TLS=1` to restore the old behaviour.
- **`veyron api-key-create`, `api-key-delete` and `api-key-list` now fail** with guidance (there is no key store); use
  `VEYRON_API_KEY` / `VEYRON_API_KEYS`. Scripts that relied on the fake success must change.
- **New environment variables:** `VEYRON_PUBLIC_HOST` (host used for the HTTP-to-HTTPS redirect; otherwise a malformed
  `Host` header is rejected), `VEYRON_IMAGE_STORE_MAX_BYTES` (upload cap, default 64 GiB, `0` = unlimited; larger bodies
  answer `413 UPLOAD_TOO_LARGE`), `VEYRON_WS_METRICS_MAX` (concurrent `/ws/metrics` streams, default 64; extra upgrades
  answer `503`) and `VEYRON_OIDC_AUDIENCE` (when set, must appear in the token's `aud`; unset keeps the old behaviour).
- **`?token=` is accepted only on WebSocket upgrade routes** (`/vnc`, `/serial`, `/tunnel`, `/ws/metrics`); other routes
  ignore it and answer `401`.
- **Input limits:** `cpus` on `POST /vms` must be 1-256 (`400 INVALID_CPUS`), `gpu.count` at most 16 (`400 INVALID_GPU`),
  and guest exec `timeout_seconds` is capped at 3600.
- **Read-only keys can no longer open VNC or serial consoles** (`write` is required); `--rate-limit 0` now disables the
  limit instead of rejecting everything.
- **Login rate limiting is per client IP**, keyed on the TCP peer address, so clients behind a reverse proxy share the
  proxy's budget.
- **Container image:** `ghcr.io/zyvorai/veyron:0.4.1` is, like 0.4.0, **not published** (the GHCR package refuses writes
  from this repository's release workflow). The chart default `latest` is still the older 2026-10-04 image; build and
  push your own image and set `image.repository` / `image.tag`.

### Known gaps in the v0.4.1 release

> **Update after release.** The statements below describe the release as first published. Afterwards the access problem
> was fixed and the workflow run was re-run: `ghcr.io/zyvorai/veyron:0.4.1` and `:latest` are now published (the package
> is private; the image is cosign-signed), and the release assets now also include `SHA256SUMS.cosign.bundle` and
> `veyron.spdx.json`. macOS binaries are still not Developer ID signed.

The container image `ghcr.io/zyvorai/veyron:0.4.1` was not published (the GHCR package grants this repository no write
access, so the `Release` workflow's Docker job fails and its release job is skipped). The GitHub Release was published by
hand with the four `veyron-{linux,darwin}-{amd64,arm64}` binaries from the tagged workflow run and a `SHA256SUMS` file.
The cosign signature, SBOM and image are absent. The macOS binaries are not Developer ID signed (`arm64` ad-hoc,
`amd64` unsigned). To publish images: package settings, *Manage Actions access*, add this repository with Write.

### Security

- **Session tokens are revocable.** Login-minted JWTs now carry a per-user token version; deleting a user or resetting
  their password rejects every token issued before (user list cached up to 5 s). A role change still applies only when
  the token expires. Tokens from older versions expire within 24 h as before.
- **OIDC audience.** `VEYRON_OIDC_AUDIENCE`, when set, must appear in the token's `aud`; unset keeps the old behaviour.
- **Login rate limit is per client.** 30 attempts per 5 minutes per client IP and 10 per IP and username, instead of one
  global budget that a single flood could exhaust for everyone. Keyed on the TCP peer address, so behind a reverse proxy
  clients share the proxy's budget.
- **Legacy `?token=` restricted** to WebSocket upgrade routes (`/vnc`, `/serial`, `/tunnel`, `/ws/metrics`); other
  routes ignore it and answer `401`.
- **API webhook delivery** passes the secret and headers to curl on stdin instead of its command line, re-validates the
  URL at delivery time and pins curl to the validated IP (`--resolve`).
- **HTTP-to-HTTPS redirect** uses `VEYRON_PUBLIC_HOST` when set and otherwise rejects a malformed `Host` header.
- **KubeVirt console proxy verifies the Kubernetes API certificate** against the cluster CA. Opt out with
  `VEYRON_KUBEVIRT_WS_INSECURE_TLS=1` (previously it never verified).
- **Image-store uploads are capped** (`VEYRON_IMAGE_STORE_MAX_BYTES`, default 64 GiB, `0` = unlimited); larger bodies
  answer `413 UPLOAD_TOO_LARGE` and the partial file is removed.

- **VeyronAction approval and VeyronPolicy changes are Admin.** `POST /crds/actions/:ns/:name/approve` and every
  non-read request to `/crds/policies*` now need `admin` (they were `write`). `POST /crds/actions` ignores `approved` and
  `autoApprove` from a caller below `admin`, so a `write` key could neither approve its own action nor delete the
  `Deny` policy that blocks it.
- **Audit log can no longer be silenced by a long URL.** The SOC audit entry for a mutating call stored the request
  path (four times) unbounded; enough long paths pushed the `veyron-soc-events` ConfigMap past 1 MiB and every later
  write was rejected without notice. Paths are cut at 256 bytes, the actor at 128, and the stored log is trimmed to
  900 KB, oldest first.
- **`/ws/metrics` streams are capped** (`VEYRON_WS_METRICS_MAX`, default 64; extra upgrades answer `503`). Each stream
  lists every VM and node every 5 s and a `readonly` key may open one.

### Fixed

- **`timeout_seconds` on guest exec was unbounded.** `u64::MAX` overflowed the relay's `+ 15 s` margin (a panic in
  debug builds, a 14 s HTTP timeout in release). It is capped at 3600 s.
- **`cpus` on `POST /vms` was not range-checked.** `0` silently became one vCPU and billions went to the backend.
  Values outside 1-256 answer `400 INVALID_CPUS`.
- **`veyron api-key-create` / `api-key-delete` / `api-key-list` no longer pretend.** There is no key store; they printed
  success and persisted nothing. They now fail and point at `VEYRON_API_KEY` / `VEYRON_API_KEYS`.

- **A read-only key could open the interactive VNC and serial consoles.** `GET /vms/:ns/:name/vnc` and `/serial` were
  classified as safe methods, so any `readonly` credential (header or `?token=`) could drive a guest's console, while the
  TCP tunnel needs `write` and screenshot/input need `admin`. Both now need `write`; the read-only
  `/console/serial` hint is unchanged. Browser sessions were unaffected because `POST /ws/ticket` already needs `write`.
- **`--rate-limit 0` rejected every request.** The flag, config and docs say `0` disables the limit, but the limiter
  answered `429` to everything. `0` now disables it.
- **`gpu.count` on `POST /vms` was unbounded** (a `write` caller could make the API allocate billions of GPU devices).
  Counts above 16 answer `400 INVALID_GPU`.

## [0.4.0] - 2026-11-11

First release published from CI. The version numbers 0.3.0 to 0.3.2 were already taken by container images pushed to
`ghcr.io/zyvorai/veyron` on 2026-10-04 (before the move to Kairon), so this release continues from 0.4.0; the `v0.3.0` and
`v0.3.1` git tags were never released. Contents are those of the 0.3.0 entry below, plus:

- **Release workflow** logs in to GHCR with the built-in `GITHUB_TOKEN` instead of a personal access token secret that was
  not configured. The `veyron` package must grant this repository Write access (package settings, *Manage Actions access*).

Known gaps in the v0.4.0 release: the container image `ghcr.io/zyvorai/veyron:0.4.0` was **not published** (the GHCR package
refused the push), so Helm's default `latest` is still the older 2026-10-04 image; and the cosign signature and SBOM were not
attached. The assets are the four `veyron-{linux,darwin}-{amd64,arm64}` binaries and `SHA256SUMS`.

## [0.3.1 (unreleased)] - 2026-11-11

First published release (the `v0.3.0` tag was cut before the release workflow's GHCR login was fixed and never produced a release). Contents are those of the 0.3.0 entry below plus:

- **Release workflow** logs in to GHCR with the built-in `GITHUB_TOKEN` instead of a personal access token secret that was not configured.

## [0.3.0 (unpublished)] - 2026-11-11

### Fixed

- **Supply chain.** CI and the release workflow pin the guestkit dependency to one tested commit (the
  release workflow was unpinned and built against whatever guestkit's default branch held), which also
  removes the `evtx` 0.12 downgrade that carried RUSTSEC-2026-0431. Dependencies are updated to their
  latest semver-compatible versions; `cargo audit` reports no vulnerabilities.

### Changed

- **Kairon is the VM engine.** Veyron is being rebuilt as the command center for
  [Kairon](https://github.com/zyvorai/kairon) `Machine`s (`kairon.zyvor.dev`), talking to the
  Kubernetes API directly. KubeVirt is a legacy, explicit opt-in that is still in the tree and not removed:
  `VEYRON_VM_BACKEND=kubevirt` (API), the CDI image routes (`/images/upload`, `/images/publish`), the Go
  `veyron-operator` chart and the CLI's VM commands (`veyron create`, `list`, `start`, `snapshot-*`, `tui`), which
  talk to KubeVirt `VirtualMachine`s directly and do not go through the Kairon backend in this release.
- **New console look.** Login, buttons, colors and components follow the Zyvor (Netra) design
  system, in light and dark themes.
- **License: Zyvor Production License v1.0** (`LicenseRef-Zyvor-Production-1.0`). The source is
  public; non-production use is free and production use needs a commercial license from
  [zyvor.dev](https://zyvor.dev). Every source file carries the SPDX header; customer tarballs ship
  `LICENSE`, `NOTICE`, `README.md` and `docs/`.
- **Fresh documentation.** The old guides, decks, PDFs, screenshots and run logs are gone; `docs/`
  now holds a small set of current guides, and the README has new hero, capability and
  architecture images built from `docs/social/`.

### Added

- **Eject install media (Kairon).** `POST /api/v1/vms/:ns/:name/cdroms/:cdrom/eject` (Write) drops
  the drive from the Machine's `spec.cdroms` (guarded by `resourceVersion`); the Kairon agent ejects
  it from the running guest, after which the VM can live-migrate. `GET /vms` reports remaining
  drives as `cdroms`, and the console gains an **Eject media** VM action. Needs Kairon with
  cdrom eject (Kairon PR #37) and FluxVM with `POST /v1/vms/{id}/cdroms/{name}/eject`.
- **Docs: network at kernel speed.** New [docs/ebpf.md](docs/ebpf.md) and README card `docs/assets/readme-ebpf.jpg`
  (rendered from `docs/social/ebpf.html`) on the FluxVM eBPF VM edge that Veyron VMs on Kairon
  run behind: what it does, evidence-linked numbers, and which controls live in Kairon today.
- **Capture a VM as a golden image (Kairon).** `POST /api/v1/vms/:ns/:name/capture` backs up the
  VM's root disk, stores it in Veyron's image store and publishes it as a `MachineImage`; track it
  with `GET /api/v1/image-captures` or the console's "Capture image" VM action.
- **Kairon only.** Veyron runs VMs on Kairon by default and never falls back to KubeVirt
  (`VEYRON_VM_BACKEND=kubevirt` is an explicit legacy opt-in). KubeVirt/CDI/operator-only
  routes answer `501 KUBEVIRT_ONLY`, readiness reports the Kairon engine, and the deploy
  scripts no longer install CDI unless `VEYRON_INSTALL_CDI=1`.
- **Import migrated VMs.** `POST /api/v1/imports` boots a disk converted by
  [h2kvm](https://github.com/zyvorai/h2kvm) (qcow2, raw, OVA, VMDK, VHD/X) as a Kairon Machine
  from an HTTP(S) URL pinned by SHA-256; h2kvm's new `--deploy-kairon` calls it, and the
  console's Images page now opens an import form.
- **Images without CDI.** On Kairon, uploads stream into Veyron's image store
  (`PUT /api/v1/image-store/:name`), `POST /api/v1/machine-images` publishes them (or any URL +
  SHA-256) as a versioned Kairon `MachineImage`, and `POST /vms` takes `image` (a catalog disk),
  `iso` + `driver_iso` (install onto a blank disk; Windows templates add `virtio-win`) and
  `root_volume` (a PVC Kairon seeds from the image). The console's Images page lists the catalog
  and uploads with progress, and the new-VM sheet gains **Boot from**: template, catalog image or
  ISO install. The API deployment now mounts a `veyron-image-store` PVC.
- **Full Kairon backend.** The whole VM API runs on Kairon Machines: pause, clone, run strategy, CPU/memory hotplug, live/cold migration with cancel,
  snapshots and backups, guest exec/patch/disk reclaim, VM logs (`GET /vms/:ns/:name/logs`),
  VNC and serial consoles through the kairon-node relay, and SSH/RDP expose. Stopping a Kairon
  VM now powers it off (`Halted`) instead of tearing it down, so image-booted disks survive.
  Relay settings come from an optional `veyron-kairon` Secret. The `kairon` cargo feature is on
  by default.
- **Gryvia integration.** Veyron auto-detects [Gryvia](https://github.com/zyvorai/gryvia) in
  `gryvia-system`, reads its API key from `gryvia-api-key`, and shows its health, container GPU
  capacity, GPU nodes, tenants and GPU-hour usage on a new **Gryvia** console page
  (`GET /api/v1/gryvia/{status,nodes,tenants,quotas,usage}`). GPU VMs honor the NVIDIA GPU
  Operator's `nvidia.com/gpu.workload.config` label: `container` nodes are reported as not
  VM-usable, and a VM whose GPU only exists there gets `422 GPU_RESERVED_FOR_CONTAINERS`.

- **Veyron AI** ([docs/ai.md](docs/ai.md)). Bring any OpenAI-compatible model, or deploy one
  in-cluster (llama.cpp on CPU, vLLM on GPU) and select it from the console. Chat with tools,
  intent-to-VM planning, natural-language search, policy drafting, capacity forecasts and
  automatic incident investigations. Every change is a **proposal** that a human approves;
  pending proposals expire after `VEYRON_AI_PROPOSAL_TTL_HOURS` (default 72).
- **MCP server and client.** `/mcp` exposes Veyron's tools to external agents; registered external
  MCP servers show up as `ext.<name>.*` tools.
- **Sandboxes.** Disposable KubeVirt VMs from a warm pool for agent code execution
  (`/api/v1/sandboxes`). They're hidden from the VM list unless `include_sandboxes=true`.
- **`scripts/console-audit.sh`**: headless layout and console-error audit of every page in the
  React console, part of `customer-readiness.sh`. Replaces the stale dashboard audit.
- **`scripts/test-ai-remote.sh`**: Veyron AI end-to-end (MCP, sandboxes, proposals, investigations,
  policy, search, forecast; `VEYRON_E2E_MODEL=1` also deploys and uses an in-cluster model).
- `adapt-existing-cluster.sh` checks the terminated-pod GC threshold and Cilium's socket-LB
  `hostns-only` setting (needed for KubeVirt guest DNS).
- VM list rows carry an `os` hint from template labels or the container disk image.
- **Kryton integration.** `/api/v1/kryton/*` proxies the Kryton machine API: status, catalog,
  machines, power, snapshots, golden-image bootstrap and jobs (`VEYRON_KRYTON_URL`,
  `VEYRON_KRYTON_TOKEN`, `VEYRON_KRYTON_PROJECT`).
- **Refreshed OS templates**, aligned with the Kryton catalog: Ubuntu 26.04, Debian 13, Fedora 44,
  CentOS Stream 10, AlmaLinux 10, Rocky 10 (Kryton golden image), openSUSE Leap 16 and Windows
  Server 2025. `ubuntu`, `debian`, `windows` and the other bare family names now point at the newest
  release; Windows templates default to 80 GiB disks with TPM.

### Fixed

- **`POST /api/v1/snapshots` answered `405`.** The static `GET /snapshots` route shadowed the nested
  router's `POST`; the route is now registered on it directly. `POST /snapshots/:ns/:vm/create`
  also honours a custom `name` (it only read `snapshot_name`).
- **Snapshots of a VM that doesn't exist** are rejected with `404` instead of leaving a snapshot
  stuck `InProgress` (CLI, both API routes and the scheduler).
- **New VMs no longer flash `Stopped`.** A VM that is meant to run reports `Starting` until the
  engine's status catches up.

- Linux template cloud-init now quotes the generated password. About one VM in 22 got a password
  starting with `!`, `@` or `%`, which made the YAML invalid: the guest skipped its user, password
  and GuestKit setup, and merging custom user-data silently dropped the template's part.
- Cloud-init user-data over 2048 bytes is stored in a Secret instead of being rejected by KubeVirt.
- Cloud-init Secret references used the wrong field name (`userDataSecretRef` instead of
  `secretRef`) and were silently dropped, in both the API and the operator.
- In-cluster llama.cpp models default to a 16k context (the agent prompt overflowed 4k), and
  requests to an in-cluster model get a 300 s timeout.
- The investigator no longer opens incidents for VMs that are being deleted.
- Paqtra status checks no longer time out on a cold cache.
- The legacy `/dashboard` redirect keeps its query string, so an OIDC callback's `?code=` survives;
  the default OIDC redirect URI is now `/console`.
- Customer tarball docs (`CLUSTER_SETUP.txt`, `PREREQUISITES.txt`) said "VMRogue" and quoted old
  KubeVirt/CDI versions; install scripts printed `/dashboard` URLs.

### Removed

- `scripts/dashboard-layout-audit.sh` and `scripts/test-remote.sh` (targeted the retired dashboard).
- Unused scripts: `deploy/remote-deploy.sh`, `demo_colors.sh`, `test_theme.sh`,
  `bootstrap-remote-alma-fix.sh`, `configure-zyra-openrouter.sh`, `console-actions-smoke.sh`,
  `publish-ghcr.sh`, `publish-customer-release.sh`, `rebuild-all-customer-tarballs-remote.sh`, and
  unsourced `scripts/lib` helpers.
- `deploy/monitoring/` (duplicated the `charts/veyron-monitoring` chart).
- Unreferenced examples: `demo_theme.rs`, `library_usage.rs`, `batch-web-cluster.yaml`,
  `custom-blueprint-example.yaml`, `production-database.kubevirt.yaml`, `web-server.kubevirt.yaml`.
- Retired templates for end-of-life or placeholder images: Ubuntu 18.04/20.04, Fedora 42/43,
  CentOS Stream 8, Debian 11, AlmaLinux/Rocky 8, RHEL, Oracle Linux, Alpine, Arch, openSUSE
  Tumbleweed, FreeBSD, Flatcar, Talos and Windows 10.

- The legal templates (`docs/legal/`), the subscription document and the legal sync, bundle and
  license-acceptance scripts.
- `presentations/`, `terraform-provider-vmrogue/`, `web/`, `e2e/`, `scripts/customer-docs/`,
  `scripts/zyvor-branding/`, `QUICK_REFERENCE.md`, `DEVELOPMENT.md`, and the PDF and welcome-page
  generation in the customer bundle.

[Unreleased]: https://github.com/zyvorai/veyron/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/zyvorai/veyron/compare/v0.7.1...v0.8.0
[0.7.1]: https://github.com/zyvorai/veyron/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/zyvorai/veyron/compare/v0.6.1...v0.7.0
