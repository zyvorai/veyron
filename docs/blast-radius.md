# Blast radius preview

The question before a stop, scale to 0, restart or delete has a **What this affects** block. It informs only: it
changes nothing and does not block the action.

## Where

Restart, Stop, Scale to 0 and Undo on Workloads and Apps; Restart and Delete on Pods; Stop, Restart and Delete on
VMs and Containers (and the Enterprise power form); Delete on volume claims; Remove on Apps.

`GET /api/v1/blast-radius/:ns/:kind/:name?action=stop|scale|restart|delete|undo[&replicas=][&delete_data=]`
(ReadOnly), `kind` = `deployment`, `statefulset`, `daemonset`, `pod`, `vm`, `volume` or `app`.

## What it reports

| Section | From |
|---|---|
| Services left without ready endpoints, or shared with other pods, with node ports and Ingresses | Service selectors, pod readiness, Ingress backends |
| For a VM: Services pointing at its address, its port forwards, other VMs on the node using the same port | EndpointSlices, the Machines |
| Volumes kept or deleted, and who else uses them | claims, pod and workload templates, Machines, the bound volume's reclaim policy |
| VMs that declare `veyron.io/depends-on` the VM | Machine labels and annotations |
| Whether it will come back, or be put back | owner references, Argo CD and Flux markers, autoscalers |

## Limits

- A read that fails or is refused is shown as **could not check**. "None found" means the reads listed under
  "Looked at" all succeeded and matched nothing; it does not mean nothing else depends on the object.
- Not looked at: network traffic, DNS or configuration that names a Service, Services without a selector in front of
  pods, Services of type ExternalName, Gateway API routes, disruption budgets, snapshots and backups, schedules that
  may start a VM again.
- At most five objects of a multi-selection are checked.
- Secrets are not read. Removing an app also deletes `<name>-credentials` if it exists.
- It reads Services, pods, workloads, claims and Machines, which an unrestricted read-only user can already list.
  Keys limited to namespaces or route groups, and tenant-scoped callers, cannot call it.
