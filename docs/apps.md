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
`run_as_user`, `dry_run`. Unknown fields are refused, so there is no way to ask for a privileged pod, host networking or a host path.

Checks: the image needs an explicit tag or `@sha256:` digest and no URL; names are DNS labels of at most 52 characters; `run_as_user` 0 is
refused; mount paths cannot be a system path; storage needs a mount path and one replica. A custom image with no `run_as_user` runs with all
capabilities dropped except `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `SETGID`, `SETUID` and `NET_BIND_SERVICE`, so a typical root-started entrypoint
works. Every pod gets `allowPrivilegeEscalation: false`, the runtime default seccomp profile and no service account token.

A deploy that fails part way deletes what it created. Deploy and remove are audit events (`app.deploy`, `app.remove`).

## Agents

| Tool | Kind | |
|---|---|---|
| `list_app_catalog` | read | the catalog |
| `list_apps` | read | deployed apps |
| `deploy_app` | change | drafts a proposal; a human approves it in the console (AI → Proposals) or with `POST /api/v1/ai/proposals/:id/approve` |
| `remove_app` | change | the same, for removal |

`deploy_app` validates the request when it drafts, so a bad request never becomes a proposal. It does not take `secret_env`: a proposal stores
its request, so a secret would be stored with it. Catalog apps get a generated password; for a custom secret use the console or the API.
The proposal's rollback removes the app and the volume it just created.

## Limits

- Tested with fakes (planning, manifests, typed objects, agent tool drafts); not verified on a live cluster.
- The API's ClusterRole gained `create`, `patch` and `delete` on `deployments` (`deploy/k8s.yaml`, the Helm chart, `deploy-k8s-remote.sh`); redeploy
  the manifests for the routes to work.
- No update route yet: remove and deploy again (with the same name and the kept volume, data survives).
- Image pull secrets and private registries are not set up here.
