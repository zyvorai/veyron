# Apps: deploy a container on Kubernetes

Veyron can deploy a popular container, or any image, as a Kubernetes Deployment with a Service, from the console (**Apps**), the API, or an
agent (MCP and the Veyron assistant). All three go through the same checks (`src/apps`), so what a person can do an agent can do, and the
other way round.

This is separate from `/containers`, which runs an OCI image as a FluxVM machine (see `kairon-ops.md`).

## What gets created

For an app named `db` in namespace `shop`:

| Object | When | Notes |
|---|---|---|
| `Deployment/db` | always | one replica (up to 20 for an app without storage); strategy `Recreate` when it has storage |
| `Service/db` | the app has a port and `expose` is not `none` | `ClusterIP`, or `NodePort` with `expose: nodeport` |
| `PersistentVolumeClaim/db-data` | the app keeps data | `ReadWriteOnce`, default size per app; an app with storage runs one replica |
| `Secret/db-credentials` | the app has generated or given passwords | the values are never returned; the response names the Secret and its keys |

All objects carry `veyron.io/kind=app`, `veyron.io/app=<catalog id or custom>` and `app.kubernetes.io/managed-by=veyron`. Only objects with
those labels are listed or removed by the app routes.

## Catalog

`GET /api/v1/apps/catalog` lists it. nginx (the unprivileged build), whoami, Redis (password protected), Memcached, PostgreSQL, MariaDB,
MongoDB, RabbitMQ and Grafana. Each runs as the non-root user its image documents, with every capability dropped.

## API

| Route | Role | |
|---|---|---|
| `GET /api/v1/apps/catalog` | ReadOnly | the catalog and the fields a custom image takes |
| `GET /api/v1/apps?namespace=` | ReadOnly | deployed apps: image, ready replicas, service (with the node port), credentials Secret |
| `POST /api/v1/apps` | Write | deploy. `dry_run: true` returns the objects with secret values hidden and creates nothing |
| `DELETE /api/v1/apps/:ns/:name[?delete_data=true]` | Write | remove. The volume is kept unless `delete_data` is true |
| `POST /api/v1/apps/:ns/:name/extend` `{hours}` | Write | move an existing expiry later (see below) |
| `DELETE /api/v1/apps/:ns/:name/expiry` | Write | keep the app forever |
| `GET /api/v1/apps/:ns/:name/command?verb=` | ReadOnly | the kubectl equivalent of `update`, `remove`, `extend` or `keep` ([show-command.md](show-command.md)) |
| `POST /api/v1/apps/:ns/:name/update` | Write | pull the app's image tag again and restart its pods (202). Refused with 422 for an image pinned by digest |
| `GET /api/v1/apps/:ns/:name/logs[?tail=&pod=&previous=]` | Write | last lines of a pod's log (`tail` 1-1000, default 200; at most 256 KiB). Write, not ReadOnly, because logs can hold secrets |

```bash
# a catalog app
curl -k -H "X-API-Key: $KEY" -X POST https://HOST:30151/api/v1/apps -d '{"app":"postgres","name":"db","namespace":"shop"}'
# any image: name and image with an explicit tag; a port to get a Service
curl -k -H "X-API-Key: $KEY" -X POST https://HOST:30151/api/v1/apps \
  -d '{"name":"web","image":"ghcr.io/acme/web:1.4","port":8080,"env":{"LOG":"debug"},"storage":"5Gi","mount_path":"/data","expose":"nodeport"}'
# the generated password
kubectl -n shop get secret db-credentials -o jsonpath='{.data.POSTGRES_PASSWORD}' | base64 -d
```

Request fields: `app`, `name`, `namespace` (must exist; not `kube-system`, `kube-public`, `kube-node-lease`, `veyron-system`, `kairon-system`,
`cert-manager`), `image`, `port`, `replicas`, `env`, `secret_env`, `storage`, `mount_path`, `command`, `args`, `expose`, `cpu`, `memory`,
`run_as_user`, `dry_run`, `keep_for_hours`, `confirm_expiry`. Unknown fields are refused, so there is no way to ask for a privileged pod, host networking or a host path.

Checks: the image needs an explicit tag or `@sha256:` digest and no URL; names are DNS labels of at most 52 characters; `run_as_user` 0 is
refused; mount paths cannot be a system path; storage needs a mount path and one replica. A custom image with no `run_as_user` runs with all
capabilities dropped except `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `SETGID`, `SETUID` and `NET_BIND_SERVICE`, so a typical root-started entrypoint
works. Every pod gets `allowPrivilegeEscalation: false`, the runtime default seccomp profile and no service account token.

A deploy that fails part way deletes what it created. Deploy and remove are audit events (`app.deploy`, `app.remove`).

## Opening, updating and logs

**URL.** `GET /api/v1/apps` gives each app an `access` object: `urls[]` (`url`, `kind` nodeport/loadbalancer/ingress, `scope` external/internal)
and a `note`. URLs come only from the Service (NodePort with a Ready node's ExternalIP, else its InternalIP; LoadBalancer status address),
and Ingresses in the same namespace that route to the Service. A ClusterIP-only app, a NodePort with no Ready node address or a LoadBalancer
with no address yet has no URL, and `note` says why; the console then shows the note instead of a link. A link built only on a node's
internal address is labelled as such because a browser outside the cluster network may not reach it. The scheme is https for port 443/8443
or a port named `https*`, and for an Ingress host with TLS; otherwise http.

**Update.** Strategic-merge patches the Deployment: a `kubectl.kubernetes.io/restartedAt` pod annotation (the rollout restart) and
`imagePullPolicy: Always` on the app container, because the catalog's `IfNotPresent` would reuse the node's cached image and a restart alone
would change nothing. The image reference is not changed, so the tag is honoured: a moving tag (`latest`) picks up the new build, a fixed
tag only gets a fresh pull of the same image. An image pinned by `@sha256:` is refused (422), since nothing newer can exist. An app with
storage uses the `Recreate` strategy, so it is briefly down. The route only touches Deployments labelled as app-catalog apps. Audited as
`app.update`. Needs only the existing `deployments` `patch` rule (verified in `deploy/k8s.yaml`, the Helm ClusterRole and
`deploy-k8s-remote.sh`; no RBAC change).

**Logs.** Reads the app container's log from the newest pod (or `pod=`, which must be a pod of this app). `pods/log` `get` is already in
all three ClusterRoles. The size is capped (1000 lines, 256 KiB, `truncated` flag). Nothing is added or redacted: what the container
prints is what you see, which is why the route needs Write.

## Expiring apps

Deploy with `keep_for_hours` (2, 8 or 24) and `confirm_expiry: true`, which needs the Admin role. The default is no expiry. The time is kept
in the `veyron.io/expires-at` annotation on the Deployment; `GET /api/v1/apps` reports it as `expiry` (`expires_at`, `seconds_left`,
`on_expiry` = `remove`, `stop` or `none`, and a `note`).

The rules are those of [machine leases](machine-leases-health.md), and they share its settings:

| Setting on veyron-api | Effect on an expired app |
|---|---|
| none (default) | stopped: scaled to 0, with an Undo record. Nothing is deleted |
| `VEYRON_LEASE_ALLOW_DELETE=true` | removed: Deployment, Service and credentials Secret. The volume is kept |
| `veyron.io/protected` label, a system namespace, or `VEYRON_LEASE_SKIP_NAMESPACES` | left alone |
| `VEYRON_LEASE_REAP_INTERVAL_SECS=0` | the reaper is off |

Turning `VEYRON_LEASE_ALLOW_DELETE` on also applies to apps that expired earlier and were only stopped: they are removed on the next pass.
An expired app that is started again is stopped again within about ten minutes; extend it or keep it forever first.

Only the leader acts, about once a minute. It touches only Deployments labelled as app-catalog apps, and only the Service and Secret that
carry the same labels. It reads the Deployment again before deleting and deletes with that read's uid and resourceVersion, so an extension
made meanwhile wins. Each outcome is audited (`app.expiry-delete`, `app.expiry-stop`) and sent to the notification channels. If the Service or
Secret cannot be deleted after the Deployment is gone, that is reported and they must be deleted by hand. Agent tools cannot set an expiry.
Tested against a fake API server; not run on a cluster.

## Drift from the applied config

When Veyron creates an app it stamps the Deployment with `veyron.io/applied-hash` (`v1:` + SHA-256 over the fields Veyron owns) and
`veyron.io/applied-fields` (a short hash per field, so a later check can name WHICH field moved). `GET /api/v1/apps` gives each app a
`drift` object and `GET /api/v1/apps/:ns/:name/drift` (ReadOnly) returns the same for one app: `status` is `in-sync`, `drifted` (with
`differences[]` of `field` and `change` = changed/added/removed) or `unknown`. The console shows it as the Config badge.

- **Owned fields** (first container): replicas, image, command, args, each env entry by name (a secret env is compared by its Secret reference),
  ports, resource requests and limits (compared as numbers, so `0.5` equals `500m`), container and pod security context.
- **Not compared**: status, resourceVersion, generation, creationTimestamp, managedFields, pod-template-hash, `restartedAt`, the rollout revision,
  `imagePullPolicy` (the Update action sets it), strategy, labels, volumes, probes, and anything the API server defaults. The Update action
  therefore does not cause drift.
- **Values are never reported or stored**: a difference is a field name (`env.LOG_LEVEL`), not what it was or is. The stored per-field hashes
  of env values are 12 hex characters of SHA-256; secret values are never in the Deployment (only a Secret reference).
- **`unknown`** means no usable stored hash (deployed before this existed, or a hash from another version): nothing is claimed.
- **Read-only.** It never fixes anything. There is no Re-apply action: the deploy route refuses an existing name, and an update path that
  rewrites the spec would be a new, riskier feature. To reset an app, remove it and deploy it again (that stamps it afresh).

## Generating a password in the console

Every secret in the catalog is a free-form password (`REDIS_PASSWORD`, `POSTGRES_PASSWORD`, `MARIADB_ROOT_PASSWORD`, `MONGO_INITDB_ROOT_PASSWORD`,
`RABBITMQ_DEFAULT_PASS`, `GF_SECURITY_ADMIN_PASSWORD`); none is a token or a key with a required format. Without any action the API generates
the password into the Secret and never returns it. In the deploy form (`frontend/src/AppSecretsSheet.jsx`) a **Generate** button next to each
password makes one in the browser instead (`crypto.getRandomValues`, rejection sampling, 16/24/32 characters, default 24, from letters and digits
without look-alikes plus `-` and `_`; `frontend/src/secretGen.js`). It is sent as `secret_env`, which replaces the generated one. The value is
shown (Hide/Show), copyable, and flagged **shown once**: the API never returns secret values, so the console cannot show it later. Deploy stays
disabled until each generated value has been copied or ticked "I saved this", like the SSH key on the create-machine form. The value lives only in
the open form's state: not in storage, URLs, logs, toasts or the audit trail (which records name, namespace, app and image). The custom-image form
has no secret field, so there is nothing to generate there. Not checked in a browser.

## Agents

| Tool | Kind | |
|---|---|---|
| `list_app_catalog` | read | the catalog |
| `list_apps` | read | deployed apps |
| `deploy_app` | change | drafts a proposal; a human approves it in the console (AI → Proposals) or with `POST /api/v1/ai/proposals/:id/approve` |
| `update_app` | change | the same, for the update above (the proposal says the app restarts and the tag may move to a newer build) |
| `remove_app` | change | the same, for removal |

There is no agent tool for logs: they can hold secrets and would be sent to the model provider.

`deploy_app` validates the request when it drafts, so a bad request never becomes a proposal. It does not take `secret_env`: a proposal stores
its request, so a secret would be stored with it. Catalog apps get a generated password; for a custom secret use the console or the API.
The proposal's rollback removes the app and the volume it just created.

## Limits

- Drift: an app deployed before this is `unknown` until it is deployed again. Only Veyron-owned fields are compared; a change to anything else
  (labels, probes, a sidecar, volumes) is not seen. An app scaled by an HPA reports `replicas` as drift (the HPA is not looked up; v1 does not
  need extra RBAC). Tested on fixtures only (unit tests, including a typed Deployment round trip); not run on a cluster, so server-side
  defaulting that a fixture does not model could in principle show false drift.
- Tested with fakes (planning, manifests, typed objects, agent tool drafts); not verified on a live cluster.
- The API's ClusterRole gained `create`, `patch` and `delete` on `deployments` (`deploy/k8s.yaml`, the Helm chart, `deploy-k8s-remote.sh`); redeploy
  the manifests for the routes to work.
- Update, URL derivation and logs are tested with fakes only (patch body, URL rules, size caps, role gates); a real rollout restart, image pull and log retrieval have not been run on a cluster.
- Image pull secrets and private registries are not set up here.
