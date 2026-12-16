# SLA dashboard and status page builder

Two features that share one source of truth, the [Time Machine](timeline.md) recording:

* **SLA dashboard** (Operations > SLA, `veyron sla-report`): availability per tenant, machine group and machine over 24 hours, 7 days and 30 days, with the coverage next to every number, targets per group, a breach list and error-budget burn.
* **Status page builder** (Operations > Status page, `veyron status-page-*`): an admin defines a public status page; a read-only, unauthenticated JSON and HTML endpoint serves only what the admin published. It is **off by default**.

The existing **SLOs** page (Operations > SLOs, `/slo/*`) measures the cluster *right now* and has no history. SLA does not replace it and does not copy it: SLA is the history view, SLOs the live one. SLA uses the same wording for verdicts (`met`, `at risk`, `breached`, `no data`) and the same burn formula.

## What is real, what is fake-tested, what is not built

| Part | State | Verified |
|---|---|---|
| Availability from recorded frames, coverage, gaps, targets, breaches, burn | built | unit tests with fixed clocks and synthetic recordings; role matrix test; **not run against a long-running live recorder** |
| Targets per group and tenant (ConfigMap `veyron-sla-targets`) | built | unit tests; end-to-end test against an in-memory ConfigMap mock |
| Status page definition, overrides, incidents (ConfigMap `veyron-status-page`) | built | unit tests; end-to-end test through the real router with a mock cluster |
| Public JSON and HTML endpoints, rate limit, auth bypass | built | unit tests, `tests/role_matrix.rs`, `tests/status_page_flow.rs`; **not exposed on a public deployment** |
| Status derived from the latest frame of the machines behind a component | built | unit tests; it is a snapshot of what Veyron recorded, not a probe of the service |
| Synthetic probes, uptime history on the public page, subscriber notifications, custom domains | **not built** | |
| Membership of a group at the time of an outage | **not built** | membership is the labels machines carry now (frames do not record labels) |

## SLA: how the numbers are made

A frame says what every machine looked like at one instant. A frame speaks for the time up to the next frame when that frame came on schedule (within twice the recording interval). After a gap it speaks for one interval only.

| Recorded state | Counted as |
|---|---|
| `Running`, no `Ready=False` or `Available=False` condition | up |
| `Running` with one of those conditions | down |
| `Stopped`, `Halted`, `Paused` | excluded (a stop on purpose is not an outage; a frame cannot tell it from a crash that ended in `Stopped`, so it is left out of both counts and shown as excluded time) |
| any other phase (`Pending`, `Failed`, `Unknown`, migrating, ...) | down |
| machine not in the frame | not counted |

Availability is `up / (up + down)`. For a group or tenant the machine-seconds are added up, so a big machine and a small one weigh the same.

**Honesty rules**

* A stretch with no frame (recorder off, API down, cluster unreadable) is **no data**. It is never counted as up or down.
* Every figure carries its **coverage**: the share of the window that frames cover.
* A window longer than the recording says so. The recorder keeps 7 days by default (`VEYRON_TIMELINE_RETENTION_HOURS`), so the **30-day figure is only a partial picture until retention is raised**, and the report says how many days it really covers.
* A figure over a window that is **less than half covered** is `low_coverage`, never `met` or `breached`, and never in the breach list.
* A machine or set with nothing measured is `no_data`.
* Group membership uses the labels machines carry now; machines deleted since are in no group.

**Targets** are a percentage above 50 and below 100: a default (99.9), and optionally one per group and per tenant. Machines use the default. They are stored in the ConfigMap `veyron-sla-targets` in the namespace veyron-api runs in. Changing them needs an admin.

**Error budget.** `burn = unavailability / (1 - target)`: 1x is exactly what the target allows. `budget used = burn x 100%` (over 100% means overspent). `allowed downtime = measured time x (1 - target)`. Status: `met` when burn is at most 1, `at risk` when below target but at least 99% available, `breached` below that.

### API

* `GET /sla/report?limit=` (viewer): recorder summary, per-window coverage and gap counts, tenants, groups, machines (worst first, capped), breaches, notes.
* `GET /sla/targets` (viewer), `PUT /sla/targets` (admin).

### CLI

```
veyron --namespace veyron-system sla-report            # tables; -o json|yaml
veyron --namespace veyron-system sla-targets
veyron --namespace veyron-system sla-target-set --default 99.9 --group web=99.95 --tenant acme=99.5
veyron --namespace veyron-system sla-target-set --clear-group web
```

`--namespace` must be the namespace veyron-api runs in (usually `veyron-system`), where the recording and the ConfigMaps live.

## Status page

### The model

One ConfigMap `veyron-status-page`:

* **title** and **description** (public).
* **components**: a public name, and a private **source**: one machine (`namespace/name`), a machine group, or a tenant. `exposeSource` is off unless the admin ticks it; then the public sees `machine web-1` or `group web` (the kind and name, never the namespace).
* **incidents**: a title, text and status (`investigating`, `identified`, `monitoring`, `resolved`) and the components they affect. Resolved incidents leave the public page after 7 days.
* **manual overrides** per component: a status (`operational`, `degraded`, `partial_outage`, `major_outage`, `maintenance`), a required reason, an optional end time. **Who and when are stamped by the server** from the caller; a client cannot send them (a page edit that carries `override`, `by`, `at` or `enabled` ignores them).

### Status of a component

* A manual override that is still in force wins.
* Otherwise the latest recorded frame of the machines behind it: `operational` when none is down, `major_outage` when all are, `degraded` when up to a fifth are down, `partial_outage` above that, `unknown` when none is measured (stopped machines are not measured).
* With no frame, or a last frame older than twice the interval, the status is **`unknown`** ("Status unavailable"). The page never says operational about something Veyron has not seen.
* The page's overall status is the worst component; one `unknown` makes it `unknown`.

### Publishing

1. Save the page (`PUT /status-page`, `status-page-apply`). Saving never publishes.
2. Preview (`POST /status-page/preview`, `status-page-preview`): exactly what the public would get, a **plan hash**, and warnings for anything that looks like an IP address, an internal cluster name, or the name or namespace of a machine behind a component that appears in the public text.
3. Publish (`POST /status-page/publish`, `status-page-publish`): an **admin**, the plan hash of the saved page and **the page title typed in full**. A changed page changes the hash, so what goes live is what was previewed. The console asks for the title in a dialog.
4. Unpublish at any time (`POST /status-page/unpublish`). Other replicas may serve a cached copy for up to 15 seconds.

Every change (save, publish, unpublish, override set or cleared, targets) is a SOC audit event with the caller's name; the API through the audit middleware, the CLI by writing the event itself.

### The public endpoints

```
GET /api/v1/public/status.json
GET /api/v1/public/status.html
```

No key. They answer **404** until the page is published (a plain `{"error":"not found"}`, the same as for a page that never existed), and a generic **503** if the cluster cannot be read (details go to the server log only).

JSON fields, and nothing else:

```
title, description, generatedAt, overall,
components[]: name, status, lastUpdate, source (only if exposeSource)
incidents[]:  title, text, status, updatedAt, components[] (public names)
```

Never present: machine, group or tenant names (unless chosen as above), namespaces, node names, addresses, override reasons, admin names, revisions, plan hashes, errors.

**Information disclosure.** The page is built by one function from an allow-list of fields (`build_public`), and a test asserts the exact key sets and that planted secrets (namespace, node, admin, reason) never appear in JSON or HTML. The text an admin types is public by definition; the preview warns when it contains internal names or addresses, but only the admin can judge the rest. Do not put anything private in a component name, a description or an incident.

**XSS.** Every value is HTML-escaped (`& < > " ' ``) in the HTML page; in JSON it is a string. The HTML has no script, no link, no image and no external resource. It is sent with `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`. (The server's usual CSP is replaced for this one response only, because a handler-set CSP is now kept by the security-headers middleware.) The editor takes only plain text: it rejects control characters and characters that reorder or hide text. The console previews with React, never with `dangerouslySetInnerHTML`.

**SSRF.** There is nothing to fetch: the page has no URL field, no webhook and no image, and the public endpoints take no parameters. Sources are Kubernetes names validated as DNS names.

**Authentication bypass.** The only unauthenticated routes added are the two exact paths above, **GET and HEAD only** (`dashboard_paths::is_public_status_route`). Not exempt: any other method, a trailing slash, a longer path, the `/api/v1/veyron/` alias, any other `/public/...` path, the editor (`/status-page...`, admin even to read) and the SLA routes. `tests/role_matrix.rs` asserts each of those answers 401 and that the two public paths answer 404 to GET and HEAD and 401 to POST, PUT, PATCH and DELETE. `tests/status_page_flow.rs` runs the whole flow.

**Rate limiting.** The routes are not exempt from the per-address limiter every other request goes through. On top of that there is a cap of 120 requests a minute over all callers (429 with `Retry-After`), because a caller that forges `X-Forwarded-For` or spreads over many addresses would not hit a per-address limit, and the public view is cached for 15 seconds so unauthenticated callers cannot make the API read the cluster more than about four times a minute. If this endpoint is internet-facing, also put it behind your ingress or CDN limits.

### Roles

| Action | Role |
|---|---|
| `GET /sla/report`, `GET /sla/targets` | viewer |
| `PUT /sla/targets` | admin |
| every `/status-page` route, reads included | admin (the editor shows which machines stand behind each public component) |
| the two public routes | no key |

### CLI

```
veyron --namespace veyron-system status-page-apply page.yaml        # saves; never publishes
veyron --namespace veyron-system status-page-show
veyron --namespace veyron-system status-page-preview [--file page.yaml] [--html]
veyron --namespace veyron-system status-page-publish --plan-hash <hash> --confirm 'Acme status'
veyron --namespace veyron-system status-page-unpublish
veyron --namespace veyron-system status-page-override website --status maintenance --reason 'Planned upgrade' --expires-minutes 60
veyron --namespace veyron-system status-page-override-clear website
```

Example `page.yaml`:

```yaml
title: Acme status
description: Live status of Acme services
components:
  - name: Website
    source: {kind: group, name: web}
  - name: Database
    source: {kind: machine, namespace: prod, name: db-1}
incidents:
  - title: Slow site
    body: We are looking into it.
    status: investigating
    componentIds: [website]
```

### Backup

`veyron-sla-targets` and `veyron-status-page` are in the state backup allow-list. Restoring a backup of a published page publishes it again.

### RBAC

No new permissions: the API already reads Machines, tenants and ConfigMaps and writes ConfigMaps in its own namespace.

### Not verified

Everything above is covered by unit tests, the role matrix test and an end-to-end test with a mock Kubernetes API. It has **not** been run on a live cluster with a recorder that has run for days, and the public endpoints have **not** been exposed on a public deployment.
