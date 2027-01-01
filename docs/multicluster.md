<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Several clusters (the Clusters page)

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Upgrade](upgrade.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

**Not tested live.** This page was written from the source (`src/api/handlers/clusters.rs`,
`src/multi_cluster/mod.rs`) and [console-coverage.md](console-coverage.md). It was not part of the clean-room run.

## What it is

One Veyron API can list every context in a kubeconfig file and point itself at one of them. It does **not** merge
several clusters into one view: at any moment the console, the CLI behind it and the AI assistant talk to one
cluster, the *active* one.

## How it works

- **Where the contexts come from.** The kubeconfig file named by `KUBECONFIG` (or `--kubeconfig`, or `~/.kube/config`)
  on the machine or pod running `veyron api-serve`. Every context in it is a cluster. The cluster's name is the
  context name; the environment label (production, staging, ...) is guessed from that name, and the region reads
  `unknown`.
- **It needs a kubeconfig with more than one context.** With only an in-cluster service account there is no kubeconfig
  and the list is empty; activating answers "No kubeconfig contexts found". To use it from the Helm or manifest
  install you must mount a kubeconfig file on the API pod and set `KUBECONFIG` to its path. The chart does not do this
  for you (not verified). Path 1 ([install.md](install.md#path-1-release-binary)) already has a kubeconfig, so it
  works there by adding contexts to that file.
- **The API.** All routes need an API key or session, like the rest of the API:

  | Route | What it does |
  |---|---|
  | `GET /api/v1/clusters` | Lists the contexts, which one is active (`current_context`), and the kubeconfig's own `current-context`. Health reads `unknown` and counts read 0 until a cluster is synced |
  | `GET /api/v1/clusters/:name/sync` | Connects with that context, counts nodes, sums CPU and memory, lists VMs, and returns the filled-in summary. A cluster without Kairon answers that Kairon is not installed; a refused request says the account in the kubeconfig cannot read VMs or nodes |
  | `POST /api/v1/clusters/:name/activate` | Checks that the context connects, then switches the API's Kubernetes client to it for everything. The choice is stored in the ConfigMap `veyron-active-kube-context` (key `context`) in the API's namespace, on the cluster the API started on, and is picked up again at the next start |

  Activating changes what **every** page shows for **everyone** using that API.
- **In the console.** **Clusters** (under Platform) syncs each context when it opens, has **Sync** and **Sync all**
  buttons, and gives admins a **Switch** button that asks for confirmation, activates that context and reloads the page.
  The same through the API:

  ```bash
  umask 077
  ( . ~/.config/veyron/api.env; printf 'Authorization: Bearer %s\n' "$VEYRON_API_KEY" ) > ~/.config/veyron/auth.hdr
  curl -sk -H @$HOME/.config/veyron/auth.hdr https://127.0.0.1:5151/api/v1/clusters
  curl -sk -H @$HOME/.config/veyron/auth.hdr https://127.0.0.1:5151/api/v1/clusters/<name>/sync
  curl -sk -H @$HOME/.config/veyron/auth.hdr -X POST https://127.0.0.1:5151/api/v1/clusters/<name>/activate
  ```

  (Replace `127.0.0.1:5151` and the file with your own. Not run for this page.)

## The Fleet page (read only, first version)

`GET /api/v1/fleet/clusters` (any role that can read, the console page **Fleet** under Platform) lists every kubeconfig
context side by side: name, whether it is the active one, reachable, apiserver version, node count, and **cloud, region, zone
and instance types** read from the nodes (`providerID`, `topology.kubernetes.io/region|zone`,
`node.kubernetes.io/instance-type`, and the EKS, GKE and AKS labels). A cluster whose nodes say nothing (k3s, kind, bare
metal) reads `unknown`; a region is only derived from a zone for AWS and GCP zone names. Each cluster gets two reads
(`/version`, then up to 500 nodes) with a 5 s limit, up to 8 at a time, at most 50 clusters; the answer is cached for 30 s
(`cached: true`), the `active` flag is not. With no kubeconfig there is one row, `in-cluster`.

Not done: switching which cluster a given user sees (activation is still one cluster for everyone), a merged VM list, VM
counts and health per cluster on this page (the Clusters page's Sync has them), per-cluster credentials beyond the
kubeconfig. Probing runs each context's credential plugin, if it has one, once per refresh. Tested against a fake kube API
on loopback (reachable, unreachable, slow, unconfigured); **not run against a real EKS, GKE or AKS cluster**, so the label
rules are checked against label sets written from the documented names, not captured from real nodes.

## Known limits

- Single active cluster, switched for all users; no side-by-side or merged VM list.
- A kubeconfig file only. In-cluster service accounts alone do not work.
- The other cluster must have Kairon (`v1beta1` Machine CRDs) and the kubeconfig account must be allowed to read
  nodes and VMs there.
- Only the cluster the API runs on holds the remembered choice. Veyron's own state (users, settings) lives where the API
  is started, not on the target cluster. The relay settings (`VEYRON_KAIRON_NODE_URL`, token) default to one set per API; list a cluster in
  `VEYRON_KAIRON_RELAY_CLUSTERS_FILE` (keyed by context name) to give it its own URL template, token and CA
  ([cloud-deployment.md](cloud-deployment.md#per-cluster-relay-settings); tested with fake relays only).
- Health, counts and region are filled by sync only; the list endpoint alone shows `unknown` and 0.
- Not part of any live test, and not tested with more than one real cluster.

## Not the same as multi-site

Two racks or sites under one control plane are [multi-site.md](multi-site.md). That is one cluster; this page is several
clusters.
