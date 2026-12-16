# Machine groups and machine compare

A machine group is a named set of Machines in one namespace, chosen by a label selector, by name, or both. You can start, stop, restart, snapshot or delete all of them in one request, and compare two to four machines side by side.

Not to be confused with the user groups on the Tenants page (`/groups`), which hold accounts for access control.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| Group CRUD (API, `veyron mgroup-*`, console) | built | unit tests; role matrix test through the real router; **not run on a cluster** |
| Bulk start, stop, restart, snapshot, delete with a plan, a per-machine result, a concurrency cap, audit | built | unit tests for planning, confirmation and the concurrency cap with a fake executor; the real actions reuse the code behind `POST /vms/:ns/:name/<verb>`; **not run on a cluster** |
| Machine compare (API, `veyron machine-compare`, console) | built | unit tests on Machine fixtures; **not run on a cluster** |

## Groups

A group is one ConfigMap `veyron-mgroup-<name>` in the namespace veyron-api runs in, labelled `veyron.io/type=machine-group`. Members are worked out each time: the Machines in the group's namespace that carry every label of the selector, plus any named ones. A selector alone with no labels matches nothing. A named machine that does not exist is reported, not an error.

```
veyron --namespace veyron-system mgroup-create web --machine-namespace prod --selector tier=web
veyron --namespace veyron-system mgroup-show web
```

## Bulk actions

`POST /machine-groups/:name/actions/:action` with `start`, `stop`, `restart`, `snapshot` or `delete`.

* **Dry run by default.** Without `"dryRun": false` nothing changes; the reply lists each machine as `planned` or `skipped` with the reason (already running, already stopped, labelled protected, no such machine).
* **Confirmation.** `stop`, `restart` and `delete` with `"dryRun": false` also need `"confirm": "<group name>"`, otherwise the request is refused with 400. The console and `veyron mgroup-run ... --apply --confirm <group>` ask for the name.
* **Protected machines.** `delete` skips any machine labelled `veyron.io/protected` (any value but `false`). Remove the label first.
* **Concurrency.** At most the group's `concurrency` machines (default 4, at most 16) at a time. One machine failing does not stop the others; each has its own `ok`, `in-progress`, `failed` or `skipped` line.
* **Audit.** The request is audited like any change, and every machine that was acted on gets its own audit entry (`vm.<action>`) naming the group.
* **Roles.** Listing and reading need read access; creating or changing groups and `start`, `stop`, `restart`, `snapshot` need write access; `delete` (even as a dry run) needs admin.

`restart` waits briefly for each machine; a restart that is still running is reported as `in-progress`.

## Compare

`GET /machines/compare?names=a,b&namespace=prod` (names may be `namespace/name`; two to four). The reply has sections (Status, Spec, Disks, Networks, Labels, Conditions) of rows with one value per machine and a `same` flag; `differences` counts the rows that differ. `veyron machine-compare a b --diff-only` prints the same.
