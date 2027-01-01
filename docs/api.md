<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# API

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Everything the console does goes through the HTTPS API under `/api/v1`. The OpenAPI document is
served at `GET /api/openapi.json` (it needs a valid key like any other route).

## Authentication

Send one of:

| Method | How |
|---|---|
| API key | `X-API-Key: <key>` (or `Authorization: Bearer <key>`). Role comes from where the key is defined, see [Keys](#keys) |
| Local account | `POST /api/v1/auth/login` with `{"username","password"}` returns a session token (a JWT, valid 24 h) |
| JWT | `Authorization: Bearer <jwt>`, HMAC-SHA256 (`VEYRON_JWT_SECRET`, `VEYRON_JWT_ISSUER`, role claim `VEYRON_JWT_ROLE_CLAIM`, default `role`; unknown or missing role means `readonly`) |
| OIDC | `Authorization: Bearer <access_token>` from your IdP, verified against JWKS ([sso.md](sso.md)) |

Notes that matter in practice:

- **`VEYRON_API_KEY` must be set.** Without it every request (except the public routes below) answers
  `503 AUTH_NOT_CONFIGURED`, even when `VEYRON_API_KEYS`, JWT or OIDC are configured.
- The only unauthenticated routes are `GET /api/v1/health`, `/` (a small JSON index), the console shell and assets
  (`/console`, `/console/*`, and the legacy `/dashboard` redirect), `POST /auth/login`,
  `GET /auth/oidc/config`, `POST /auth/oidc/token`, `GET /platform/guestkit/binary` and the image-store blob download
  (the SHA-256 in its path is the credential).
- Login needs `VEYRON_JWT_ISSUER` (otherwise `503`); without `VEYRON_JWT_SECRET` a generated key from the Secret
  `veyron-session-key` signs the tokens. Logins are rate limited per client: 30
  attempts per 5 minutes per client IP and 10 per 5 minutes per IP and username (`429 RATE_LIMITED`); one client's
  flood does not lock out others. The client IP is the TCP peer address; behind a reverse proxy set `VEYRON_TRUSTED_PROXIES`
  (comma-separated IPs or CIDRs of the proxy) and it is the right-most untrusted `X-Forwarded-For` entry instead.
  Without it all users share the proxy's address and its budget. Passwords are at least 8 characters, stored as
  Argon2 hashes in the `veyron-users` Secret. Session tokens last 24 h but are revocable: deleting a user or
  resetting their password invalidates every token issued before (checked against the user list, cached for up to
  5 s). Changing a user's role is not applied to tokens already issued (the role is in the token), and tokens issued
  before this check existed expire on their own within 24 h.
- The legacy `?token=<key>` query parameter is accepted only on WebSocket upgrade requests (`/vms/:ns/:name/{vnc,serial,tunnel}`
  and `/ws/metrics`), where browsers cannot set headers. On every other route it is ignored and the request answers
  `401`. Use headers; consoles should use a ticket.
- OIDC bearer tokens are checked for signature (RS256 or ES256 via `VEYRON_OIDC_JWKS_URL`), issuer and expiry, and for
  audience when `VEYRON_OIDC_AUDIENCE` is set (unset: not checked). Without a JWKS URL, tokens are validated by calling `VEYRON_OIDC_USERINFO_URL` when set,
  and rejected otherwise.

Browser console, serial and tunnel sessions use a one-time ticket from `POST /api/v1/ws/ticket` (needs the `write`
role, valid 60 s, single use, held in the API process's memory), passed as `?ticket=` on
`/vms/:ns/:name/{vnc,serial,tunnel}`. The ticket carries the role of the caller that requested it, so long-lived
credentials never go in a WebSocket URL. With more than one API replica the upgrade must reach the replica that
issued the ticket (session affinity), see [enterprise-workflows.md](enterprise-workflows.md).

## Roles

Three roles, each including the one below it. The rule is by route and method, from
`src/api/auth_context.rs` (`/api/v1/veyron/*` is an alias of `/api/v1/*` and gets the same rules):

| Role | Can |
|---|---|
| `readonly` | `GET`, `HEAD` and `OPTIONS` on everything except the routes listed below; chat, search, intent and draft AI routes; `POST /mcp`; the Copilot `ask` and `chat` routes; the side-effect-free enterprise checks (`POST /enterprise/blueprints/validate`, `/enterprise/placement`, `/enterprise/assess/*`) |
| `write` | Create, change and delete VMs, snapshots, networks, alerts and the rest; also `GET` on `/vms/:ns/:name/{vnc,serial,tunnel}` (the interactive consoles and the TCP tunnel), `/diagnostics/*` and `/network/capture/*`. A `write` key cannot approve a `VeyronAction` or change a `VeyronPolicy` (both `admin`), and a `readonly` key cannot open VNC or serial |
| `admin` | The routes below, and user management |

Some `GET` routes need `write` because they can expose credentials: `/vms/:ns/:name/{manifest,yaml}` and
`/gitops/export`.

Admin-only routes:

- `/auth/users*` and `/auth/api-keys*` for every method, including `GET`
- `GET /vms/:ns/:name/{screenshot,diagnostics/.../memory-dump}`, `POST /vms/:ns/:name/input`, and
  `/migrations/.../recovery`
- any non-read request to a path containing `/restore`
- non-read methods on `/dr/*`, `/tenants*`, `/platform/*` (except the public GuestKit binary download),
  `/kairon/fleet/*`, `/machine-images*`, `/soc/playbooks/*`
- `POST /gitops/sync`, `POST /catalog/sync`, `POST /clusters/:id/activate`
- `POST /health/fix/:id`; non-read methods on `/quotas*`, `/limit-ranges*` and `/backup-schedules*`
- node maintenance (`/nodes/:name/maintenance*`), `POST /kairon/advice/migrations/apply`, `/vms/:ns/:name/freeze` and
  `thaw`, and changes to `/vms/:ns/:name/network-policy`
- `POST /nodes/:name/{cordon,uncordon,reboot}`, `DELETE /storage/orphans`
- `DELETE /image-store/:name`, `POST /vms/:ns/:name/capture`
- changes to a VM's network access (`/vms/:ns/:name/egress*`, `/egress/apply`, `/nodes/:name/egress-defaults`)
- `POST /crds/actions/:ns/:name/approve` and non-read methods on `/crds/policies*` (a `write` caller's `POST /crds/actions`
  has `approved` / `autoApprove` cleared)
- node branches (`/nodes/:name/branches/...`) and agent-session approvals, grants and promotion
- `/ai/settings/llm` and `/ai/mcp-servers*` for non-read methods (a `GET` of either is `readonly`; neither returns secrets)

AI routes that only read or draft (`/ai/chat`, `/ai/chat/stream`, `/ai/search`, `/ai/intent/vm`,
`/ai/policies/draft`, `/mcp`) need only `readonly`; anything they want to change becomes a
proposal that needs the step's role to approve. See [ai.md](ai.md).

### Keys

- `VEYRON_API_KEY` is a single key with the `admin` role.
- `VEYRON_API_KEYS` holds several keys in the form `name:key:role`, comma-separated, for example
  `ops:k1:admin,ci:k2:write,viewer:k3:readonly`. The role is `admin`, `write` or `readonly` (`read` is accepted too);
  a missing or unknown role means `readonly`. Neither a name nor a key may contain `:` or `,`. The name is what
  appears as the actor in the audit log. In Helm the extra keys are `auth.additionalKeys`; with `deploy/k8s.yaml` they
  come from the optional `veyron-rbac-keys` Secret.
- **Stored keys** (unreleased): `veyron api-key-create`, `api-key-list` and `api-key-delete`, or the admin-only REST
  routes below, manage persistent keys with a role, optional namespace scopes and an optional expiry. They live in one
  Secret (`veyron-api-keys`, key `keys.json`) in the API's namespace. Environment keys are unchanged and always take
  precedence; stored keys are an addition, not a replacement.
  - A stored key looks like `vk_<id>_<secret>`. The plaintext is returned **once**, in the create response, and is never
    stored or logged. The Secret holds only `SHA-256(domain | pepper | salt | key)` with a random per-key salt, plus
    metadata. Keys are 256-bit random values, so a fast salted hash is enough; the pepper is kept outside the Secret.
    The pepper is `VEYRON_API_KEY_PEPPER` (16+ characters) if set, otherwise derived from `VEYRON_API_KEY`. Rotating
    either one invalidates every stored key, and the CLI needs the same value as the server (`api-key-list` warns when
    it differs). With neither set, the store is disabled.
  - Verification looks the key up by id, recomputes the hash and compares in constant time. Revoked, expired,
    unknown and malformed keys all get the same `401`. A stored key's audit subject is `key:<name>`.
  - Revocation is immediate on the replica that handled it and takes at most 5 seconds on other replicas (read cache).
    If the Secret cannot be read, stored keys are rejected (fail closed); environment keys keep working.
  - `scopes` limits a key to namespaces. A scoped key works only on routes that name the namespace in the path
    (`/api/v1/vms/{ns}/{name}/...`); cluster-wide routes, key management and routes where the namespace is only a
    query parameter or body field get `403`. Empty scopes or `*` means no restriction. The role still applies on top.
  - `route_groups` limits a key to route groups: `vms:read`, `vms:write` (includes read), `backups` (backups, backup
    schedules, snapshots, snapshot schedules, Velero), `network`, `storage` and `costs`. The group is decided by the
    first path segment. A key with groups gets `403` on every route that is in none of them (users, key management,
    SOC, nodes, ...). Empty means no restriction. Groups, namespaces and the role must all allow a request.
    `restore` is in `backups`, `network-policies` and `egress` in `network`, `disks` in `storage`.
    Default deny: every other mounted route (identity and `/auth/*`, SCIM, discovery, remediation, content library and
    cluster blueprints, status page, state backup, notification channels, webhooks, change requests, maintenance windows,
    compliance, SLA/SLO, SOC, nodes, the MCP endpoint, ...) is in no group and is listed with its reason in
    `UNSCOPED` in `src/api/route_groups.rs`. `tests/route_group_coverage.rs` fails CI when a mounted route is neither
    in a group nor in `UNSCOPED`, so a new route has to be classified.
  - Body namespaces: a namespace-scoped key is already refused on `POST /api/v1/cluster-blueprints/{name}/apply` (the
    namespace is not in the path). The handler also compares the body `namespace` with the key's scopes and answers
    `403` ("API key is scoped to namespaces [...] and cannot apply a blueprint into namespace ...") before reading the
    blueprint; tenant admission still runs when the VMs are created. Other body or query namespaces (VM create, batch,
    listings) are only reachable by keys with no namespace scopes, except `GET /vms?namespace=` which is rewritten.
  - A key past its expiry (or revoked) gets `401` with `API key has expired; create a new one` (or `has been revoked`),
    but only after its secret verified; unknown and malformed keys still get the generic `401`.
  - Revoked and expired records stay for audit and are dropped 90 days after they stop working. The store holds at most
    200 records.
  - Creation and revocation are written to the audit log (and the SOC event store) with the actor, key id and key name,
    never the key.

  | Route (Admin only) | Does |
  |---|---|
  | `GET /api/v1/auth/api-keys[?include_inactive=true]` | List keys: id, name, role, scopes, status, created/expiry/revoked times. No salt, hash or key |
  | `POST /api/v1/auth/api-keys` | Body `{"name","role","scopes":[...],"route_groups":[...],"expires_in_days":N}`; `role` is `admin`, `write` or `readonly` (default). Returns `201` with the record plus `key` (shown once) |
  | `DELETE /api/v1/auth/api-keys/:id` | Revoke by id or name. `404` if no active key matches |

  CLI: `veyron api-key-create NAME -p write --expires 90 --namespace-scope team-a --scope vms:read,costs`, `veyron api-key-list [--active-only]`
  (environment and stored keys together, same JSON shape as before for environment keys), `veyron api-key-delete ID_OR_NAME`.
  `--rate-limit` is rejected: per-key rate limits are not implemented. Environment keys cannot be revoked here; remove
  them from `VEYRON_API_KEY` / `VEYRON_API_KEYS` (Helm: `auth.apiKey`) and restart.
- `veyron api-key-list` shows an environment key's fingerprint (the first 8 hex characters of its SHA-256), which lets
  you check which key a client holds without printing it. Stored keys show their id instead.
- Local console accounts are managed under **Security → Users and roles** (admin only), or through
  `/api/v1/auth/users`.

## Route families

| Area | Examples |
|---|---|
| VMs | `GET/POST /vms`, `POST /vms/:ns/:name/{start,stop,restart,pause,unpause,migrate}`, `DELETE /vms/:ns/:name` |
| Compute | `POST /vms/:ns/:name/clone`, `GET/POST /vms/:ns/:name/resize`, `POST /vms/:ns/:name/hotplug`, `PUT /vms/:ns/:name/run-strategy`, `POST /vms/bulk` |
| Health | `GET /health`, `GET /health/checks`, `POST /health/fix/:id` |
| Manifests | `GET /vms/:ns/:name/manifest`, `GET/PUT /vms/:ns/:name/yaml`, `GET /gitops/export?namespace=` |
| Access | `GET/PUT/DELETE /vms/:ns/:name/expose` (SSH), `/rdp-expose` (RDP). Outbound access is `/vms/:ns/:name/egress`; `PUT .../network/internet` answers 501 |
| Console | `GET /vms/:ns/:name/vnc`, `/serial` (WebSocket, `write` role, ticket required) |
| Guests | `GET /vms/:ns/:name/guest/{status,evidence,doctor,fix-plan}`, `/guest-filesystem`, `POST /vms/:ns/:name/guest/patch` |
| VM disks | `GET /vms/:ns/:name/volumes/status`, `POST …/volumes/{hotplug,hotremove}`, `POST …/storage/data-disk` (+ `/defaults`), `GET …/migrations` |
| Data | `/snapshots`, `/snapshot-schedules`, `/backups`, `/backup-schedules`, `/clones`, `/storage/{usage,pools,orphans}`, `/velero/*`, `/atlas/*` |
| Images | `/images`, `/images/catalog` (upload and publish go through the Kairon image catalog below) |
| Image catalog (Kairon) | `GET/POST /machine-images`, `DELETE /machine-images/:name`, `PUT /image-store/:name` (raw body upload), `GET /image-store`, `DELETE /image-store/:name` |
| Imports | `GET/POST /imports`, `GET/DELETE /imports/:ns/:name`, `POST /imports/:ns/:name/retry`, `POST /imports/validate`, `POST /imports/batch`, `POST /imports/csv-to-json` — boot a migrated disk (h2kvm) on Kairon from a URL + SHA-256; see [migrate.md](migrate.md) |
| Import mappings | `GET/POST /import-mappings`, `GET/PUT/DELETE /import-mappings/:name` — named source-network/datastore to Kairon network/pool profiles, applied with `"mapping": "name"` on an import |
| Console log | `GET /vms/:ns/:name/logs?tail=` (plain text serial console output, `write` role) |
| Fleet | `/nodes`, `/gpus`, `/pods`, `/workloads`, `/capacity/headroom`, `/platform/capabilities` |
| Diagnosis | `GET /why/:ns/:kind/:name` ([why-stuck.md](why-stuck.md)), `GET /blast-radius/:ns/:kind/:name` ([blast-radius.md](blast-radius.md)), `GET /workloads/:ns/:kind/:name/command`, `GET /apps/:ns/:name/command` ([show-command.md](show-command.md)) |
| Operations | `/alerts`, `/events`, `/incidents/timeline`, `/logs`, `/metrics`, `/costs`, `/costs/budgets`, `/recommendations`, `/slo/*`, `/self-healing/*` |
| Security | `/soc/*` ([soc.md](soc.md)), `/security/{findings,posture}`, `/compliance/*`, `/audit/{trail,stats}` (who changed what through Veyron; filter and export at `/soc/audit`), `/rbac/*`, `/vms/:ns/:name/security` |
| Platform | `/operators`, `/helm/releases`, `/namespaces`, `/quotas`, `/gitops/*`, `/catalog/*`, `/custom-resources`, `/clusters` |
| Network | `/network/{interfaces,bandwidth,nads}`, `/cilium/*`, `/network-policies`, `/ingress`, per-VM `/vms/:ns/:name/{network/*,egress*}` (see [kairon-ops.md](kairon-ops.md)) |
| AI | `GET /ai/{status,tools,forecast,investigations}`, `POST /ai/{chat,chat/stream,search,intent/vm}`, `POST /ai/policies/{draft,preview}`, `POST /ai/investigations/run` |
| AI proposals | `GET /ai/proposals`, `GET /ai/proposals/:id`, `POST /ai/proposals/:id/{approve,reject}` |
| AI models | `GET/POST /ai/models`, `DELETE /ai/models/:ns/:name`, `GET/PUT /ai/settings/llm` |
| MCP | `POST /mcp` (MCP server, Streamable HTTP), `GET/PUT /ai/mcp-servers`, `POST /ai/mcp-servers/:server/call` |
| Sandboxes | `GET/POST /sandboxes`, `GET/DELETE /sandboxes/:id`, `POST /sandboxes/:id/exec`, `GET/PUT /sandboxes/:id/files` |

`/slo/*` measures one moment: Veyron records no availability history. Only machines whose `spec.powerState` is `Running` (and that are not idle-suspended or being deleted) count. Budget fields are percentages of the error budget, `burn_rate` is `unavailability / (1 - target)`, and `burn_rate_1h`, `burn_rate_24h` and `projected_exhaustion_hours` are always `null`. A failed machine list returns `502`.

### Costs, budgets, chargeback and waste

Every figure is an estimate: the configured unit prices times what machines are sized at (and, for findings, what Prometheus measured). Nothing is billing data.

| Route | |
|---|---|
| `GET /costs/pricing` | Unit prices in use. Set `VEYRON_PRICE_CPU_HOUR` (default 0.048), `VEYRON_PRICE_MEMORY_GIB_HOUR` (0.006), `VEYRON_PRICE_STORAGE_GIB_MONTH` (0.073) and `VEYRON_PRICE_CURRENCY` (USD). A value that is set but not a non-negative number is an error (`500 PRICING_CONFIG_INVALID`), never a silent default. The response also has `node_prices`: one row per cloud, region and instance type among the nodes, `price_source` `list price` (from the tables shipped in the binary, with `source_url`, `retrieved` and `kind`) or `placeholder` (no shipped price; the unit rates apply). |
| `GET /costs/chargeback?group_by=namespace\|tenant\|label:KEY` | Monthly run-rate: Running machines at configured size, plus Bound volume capacity. Tenants come from `/tenants` (their `namespaces`); machines without the label, and volumes no machine uses, are `(unattributed)`. Network is not charged: nothing measures it. |
| `GET /costs/rightsizing?window_hours=168` | Idle and oversized machines from measured utilisation. `503 UTILISATION_UNAVAILABLE` with `missing` when there is no source. |
| `GET /costs/waste?window_hours=168` | Orphaned volumes (the `/storage/orphans` scan, priced) plus idle machines. Orphans need no utilisation; if there is none, `utilisation.available` is `false` with the reason and idle machines are not listed. |
| `GET/POST /costs/budgets`, `GET/PUT/DELETE /costs/budgets/:name` | Server-side budgets in ConfigMaps (`veyron-system`, `veyron.io/type=budget`). Scope: `all`, `namespace:NAME`, `label:KEY=VALUE`, `tenant:ID`. `thresholds` are percents of `monthly_limit` (default `[80, 100]`). Writes are Admin. Older bodies with `namespace` and `alert_threshold_percent` still work. |
| `POST /costs/budgets/evaluate` | Admin. Alerts each newly crossed threshold once per calendar month (UTC). A threshold is recorded only after its alert was delivered. |

Utilisation source: Prometheus (`VEYRON_PROMETHEUS_URL`) scraping kairon-node's `kairon_machine_resource_usage`. metrics-server is not used because it reports Pods and Nodes and a Kairon machine is not a Pod. CPU is the average since the machine started, so bursts are invisible and CPU findings are `confidence: low`; memory is host memory held, which over-states what the guest uses. A machine needs at least 24 samples in the window to be judged.

Budget spend is the projected monthly run-rate, not spend so far (no cost history is kept). Alert delivery: due alerts go to the `BudgetAlertSink` trait (`src/finops/budgets.rs`); the only sink today is the server log, and nothing runs the evaluation on a timer yet. The alerts slice is expected to implement the sink over notification channels and schedule `evaluate`.

CLI: `veyron budget-list|budget-create|budget-status|budget-delete|budget-evaluate`, `chargeback`, `cost-optimize`, `cost-waste` call these routes with `VEYRON_URL`, `VEYRON_API_KEY` and, for a self-signed certificate, `VEYRON_INSECURE=1`.

Verification: unit tests with a fake utilisation source and in-memory objects, and the role matrix through the real router. Not yet run against a live cluster or a real Prometheus.

### Images on Kairon

Images come from Kairon's catalog. Upload a file into Veyron's image store, publish it as a
cluster-scoped `MachineImage`, then create VMs from it by name:

```bash
# 1. Upload (Write role). The body is the raw file; Veyron hashes it while it streams.
curl -sk -X PUT -H "X-API-Key: $VEYRON_API_KEY" --data-binary @ws2022.iso \
  "https://$HOST:30151/api/v1/image-store/ws2022.iso"

# 2. Publish (Admin). kind defaults to iso for .iso uploads, disk otherwise.
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/machine-images" \
  -d '{"name":"ws2022-iso","from_store":"ws2022.iso","os":"windows"}'

# Or publish a disk that already lives on an HTTP(S) server
#   {"name":"ubuntu-24.04","url":"https://…/noble.qcow2","sha256":"…","format":"qcow2",
#    "kind":"disk","disk_size":"20Gi","cpu":"2","memory":"4Gi"}

# 3a. Boot from a catalog disk image
#   POST /vms {"name":"web1","template":"ubuntu-24.04","image":{"name":"ubuntu-24.04"}}
# 3b. Install from an ISO onto a blank disk (Windows templates add the virtio-win CD when that
#     MachineImage exists; "driver_iso" picks another, "" attaches none)
#   POST /vms {"name":"win01","template":"windows-2022","iso":"ws2022-iso","disk_size":"80Gi"}
# 3c. Put the root disk on a PVC (empty, Filesystem mode); Kairon seeds it on first start
#   POST /vms {…, "image":{"name":"ubuntu-24.04"}, "root_volume":"web1-root"}
```

Kairon nodes download uploads from `GET /api/v1/image-store/blobs/<sha256>`. That path needs no
credentials (kairon-node sends none): the digest works as the capability and every node checks the
bytes against it. Publishing an upload writes the blob URL into the `MachineImage`; set
`VEYRON_IMAGE_STORE_PUBLIC_URL` when nodes should use another address than the API's NodePort.
Deleting an upload that a `MachineImage` still uses answers `409 IN_USE`.

`image` resolves a `MachineImage`. Without `disk_size` the root disk
takes the image's size (or the `MachineImage`'s `defaults.diskSize`); a size smaller than the image
fails rather than truncating it. VMs with install media attached can't live-migrate; eject the
media first.

#### Eject install media

`POST /api/v1/vms/:ns/:name/cdroms/:cdrom/eject` (Write) removes that drive from the Machine's
`spec.cdroms`. The node agent then ejects the disc from the running guest; a stopped VM just comes
back without it. The drive is not re-inserted on the next start. The patch is pinned to the
Machine's `resourceVersion`, so a concurrent edit answers `409 CONFLICT`; retry. A name that isn't
in the spec answers `404 CDROM_NOT_FOUND`. When Kairon's Machine admission webhook is enabled, a
Kairon release that predates eject rejects the change with `422 EJECT_REJECTED`; without the
webhook an older kairon-node accepts the edit but leaves the disc in until the VM is recreated.
The answer is `202` with the drives still attached:

```bash
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" \
  "https://$HOST:30151/api/v1/vms/default/win01/cdroms/install/eject"
# {"namespace":"default","vm":"win01","ejected":"install","cdroms":["drivers"],…}
```

`GET /api/v1/vms` lists the remaining drive names as `cdroms` for Kairon VMs, and the console shows
an **Eject media** action on VMs that still have one. Removal only: attaching new media to an
existing VM is not supported.

#### Scheduled backups

`/api/v1/backup-schedules` manages Kairon `MachineBackupPolicy` objects: kairon-controller takes
incremental and full copies of a Machine's disks to your S3 bucket and applies retention. Kairon
marks this experimental. It needs:

- an S3-compatible bucket;
- a Secret in the Machine's namespace with `accessKeyId` and `secretAccessKey` (and, for encryption,
  one with a 32-byte `key`), labelled `kairon.zyvor.dev/backup-credentials=true`;
- Kairon installed with `node.cbtBackup.enabled=true`, which Veyron cannot check;
- a node labelled `kairon.zyvor.dev/cbt=true` (kairon-node sets it) and a Machine that boots from
  an image.

`GET` returns the schedules and a `prerequisites` object. `POST` and `DELETE` need the Admin role,
because a schedule sends VM disks to the endpoint it names. A schedule takes Secret names, never
credentials. To make the Secret from the console or the API, `POST /api/v1/backup-schedules/credentials`
(Admin) with `{"namespace","name","access_key_id","secret_access_key"}` creates a new labelled Secret;
it refuses to touch an existing one and never returns the keys. Deleting a schedule keeps the backups already taken; nothing prunes them afterwards.

```bash
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/backup-schedules" \
  -d '{"namespace":"default","vm_name":"web1","every":"1d","full_every":"7d","keep_daily":7,
       "s3":{"endpoint":"https://s3.example.com","bucket":"vm-backups","credentials_secret":"s3-backup"}}'

curl -sk -X DELETE -H "X-API-Key: $VEYRON_API_KEY" \
  "https://$HOST:30151/api/v1/backup-schedules/default/web1-backup"
```

#### Capture a VM as a golden image

`POST /api/v1/vms/:ns/:name/capture` (Admin) turns a running or stopped Kairon VM's root disk into a
new catalog image. It answers `202` and runs in the background: Veyron takes a `MachineBackup`
(guest filesystems are frozen while the guest agent answers; `"quiesce":"required"` fails without
it, `"never"` skips it), streams the backup's root qcow2 from the node's kairon-node relay into the
image store, publishes a `MachineImage` of kind `disk`, then deletes the backup unless
`"keep_backup":true`.

```bash
curl -sk -X POST -H "X-API-Key: $VEYRON_API_KEY" -H 'Content-Type: application/json' \
  "https://$HOST:30151/api/v1/vms/default/web1/capture" \
  -d '{"name":"web-gold-v1","os":"linux","disk_size":"20Gi","cpu":"2","memory":"4Gi"}'
# → {"phase":"BackingUp","backup":"web1-capture-20261008…",…}

curl -sk -H "X-API-Key: $VEYRON_API_KEY" "https://$HOST:30151/api/v1/image-captures"
# phases: BackingUp → Downloading → Publishing → Succeeded | Failed (with message)
```

The name must be new in both the catalog and the store (`409` otherwise). Generalize the guest
first if clones need fresh identities (`cloud-init clean`, Sysprep `/generalize` on Windows). Only
image-backed root disks can be captured; a root disk on a PVC belongs to `MachineSnapshot`. Job
records are ConfigMaps labeled `veyron.io/type=image-capture` in the API namespace;
`DELETE /api/v1/image-captures/:image` removes a finished one. Needs Kairon with the
`/backup-root` relay route and FluxVM with `GET /v1/backups/{name}/root`.

Query `?namespace=all` for cluster-wide lists. `GET /vms` leaves agent sandbox VMs out unless
you pass `include_sandboxes=true` or ask for their namespace.

Creating a snapshot (`POST /snapshots`, or `POST /snapshots/:ns/:vm/create`) takes the VM as
`vm_name` and an optional `name` (`snapshot_name` also works); a VM that doesn't exist returns
`404` and creates nothing. A VM that is meant to run reports `status: "Starting"` until the engine
confirms it, so a just-created VM never reads `Stopped`.

Snapshot schedules take standard five-field cron (`minute hour day month weekday`, UTC), for
example `0 2 * * *`; Veyron stores it with a leading seconds field (`0 0 2 * * *`). Six-field
expressions are accepted unchanged.

## Errors

Errors come back as JSON with an HTTP status that means something: `400` bad input, `401` no or bad
credentials, `403` role too low, `404` missing, `409` conflict (for example migrating a GPU
passthrough VM), `413` upload over the cap, `422` failed preflight, `429` rate limited, `503` not configured or
over a concurrency cap. Features the current VM engine can't provide return
`501 Not Implemented` with a reason, never a fake success.

Names in the path or in `?namespace=` must be valid: a namespace is an RFC 1123 label, an object name on a
namespaced, node or pod route is an RFC 1123 subdomain (dots allowed), and any other path value is one plain
segment. Otherwise the answer is `400`.

`DELETE /pods/:ns/:name` is `403` in `kube-*`, `veyron-system` and `kairon-system`.

### Request ids

Every response carries an `X-Request-Id` header, including `401`, `403`, `429` and timeout responses. A request that
already has one (from an ingress, a service mesh or your own client) keeps it when it is 1-64 characters of
`A-Z a-z 0-9 . _ -`; anything else is replaced, and a request with none gets a generated `req-<microseconds>-<hex>` id.
Quote it when reporting a problem so the request can be found in the proxy and server logs.

### Limits worth knowing

| Limit | Behaviour |
|---|---|
| Global rate limit | One fixed 60 s window per client (client IP plus credential; the client IP is the peer, or the right-most untrusted `X-Forwarded-For` entry when the peer is in `VEYRON_TRUSTED_PROXIES`, empty by default): `--rate-limit` requests per minute (default 600, sized for ~70 requests a minute from one console session on its heaviest page; `0` disables), then `429 RATE_LIMITED`. Exempt: `/api/v1/health`, `/auth/oidc/config`, `/auth/oidc/token`, `/`, and `GET`/`HEAD` polling of the console's read routes (`/vms`, `/nodes`, `/events`, `/alerts`, ...). The console shell and its asset files skip authentication but do count against the limit. Copilot LLM calls have their own limit (`VEYRON_AI_RATE_LIMIT_PER_MIN`, default 20: `429 AI_RATE_LIMITED`) |
| Login | 30 attempts per 5 minutes per client IP and 10 per IP and username (`429 RATE_LIMITED`) |
| Request timeout | 30 s for ordinary routes (`VEYRON_HTTP_REQUEST_TIMEOUT_SECS`); the VNC, serial, tunnel and `/ws/metrics` WebSockets, the long-running AI routes (`/ai/chat*`, `/ai/search`, `/ai/investigations/run`, ...), `/mcp`, `/sandboxes*` and the image-store transfer routes are exempt. On a change (non-GET) the `408` ends only the waiting: the work carries on (up to 15 minutes) and logs how it ended. Restart and cold resize answer `202` with `in_progress: true` instead; the VM list's `power_operation` shows how they end |
| JSON bodies | 10 MiB. Image-store uploads stream and are not subject to it; they have their own cap, `VEYRON_IMAGE_STORE_MAX_BYTES` (default 64 GiB, `0` = unlimited): `413 UPLOAD_TOO_LARGE`, and the partial file is removed |
| `POST /vms` | `start: false` creates the VM stopped (it never boots); `true` or omitted creates it running, and the response `started` says which. `cpus` must be 1-256 (`400 INVALID_CPUS`); `gpu.count` at most 16 (`400 INVALID_GPU`) |
| Guest exec | `timeout_seconds` is capped at 3600 |
| `/ws/metrics` | At most `VEYRON_WS_METRICS_MAX` concurrent streams (default 64); further upgrades answer `503`. A `readonly` key may open one |

Every mutating call on VMs, snapshots, expose routes, guest agent, `/soc/*`, AI proposals and models, and
sandboxes is recorded in the SOC event log after authentication succeeds, with the key name, username or token
subject as actor; the path is cut at 256 bytes and the actor at 128. See [soc.md](soc.md).

## Example

```bash
BASE=https://<node-ip>:30151
H="X-API-Key: $VEYRON_API_KEY"

curl -sk -H "$H" "$BASE/api/v1/vms?namespace=all"
curl -sk -H "$H" -X POST "$BASE/api/v1/vms/default/demo/stop"
curl -sk -H "$H" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/snapshots" \
  -d '{"vm_name":"demo","namespace":"default","name":"before-upgrade"}'
```
