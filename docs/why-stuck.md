# Why is it stuck?

On a Pod or Workload (and on an app that is short of pods), **Why is it stuck?** answers in one sentence per problem,
with the condition, event or container state it rests on and a suggested fix.

`GET /api/v1/why/:ns/:kind/:name` (ReadOnly), `kind` = `pod`, `deployment`, `statefulset` or `daemonset`.

| It looks at | It can say |
|---|---|
| Pending | the scheduler's reasons (CPU, memory, taints, selector, volumes, pod limit, ...), scheduling gates, mount, attach and sandbox failures, a running init container |
| Terminating, past its deadline | a finalizer, a node that is not ready, a failed kill |
| Crash loop | out of memory, a command that cannot be started, a failing liveness or startup probe, a program that exits successfully |
| Image pull | not found, needs a login, rate limit, registry unreachable, wrong architecture, invalid name, pull policy Never |
| Also | evicted pods, a missing Secret or ConfigMap, failing readiness probes, pods refused by quota |

When the objects do not say why, the cause is **unknown** and the raw evidence is shown. A plain non-zero exit code is
unknown: read the previous log.

- `verdict` is `stuck`, `not_stuck` or `unknown`. A pod or workload that cannot be read is an error. If events or a node
  cannot be read they are listed in `read_errors` and the verdict is never `not_stuck`.
- Kubernetes keeps events for a short time (an hour by default), so an old problem may have less evidence.
- Container logs and termination messages are not read.
- It reads only pods, workloads, events and nodes, which a read-only user can already list. Keys limited to namespaces
  cannot call it.
