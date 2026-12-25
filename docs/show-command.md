# Show the command

The console shows the kubectl equivalent of what it does, so you can read it before agreeing, copy it, or script it.

## Where

- The question before **Restart**, **Stop**, **Scale** down, **Undo**, app **Update**, **Remove** and **Keep forever**, and
  before a delete on the resource pages, has **Show the command**.
- After an action a panel at the bottom left shows what was run. This covers actions with no question (Start, scale up,
  app Deploy and Extend) and deletes made from any page.

Workload and app commands are built by the server from the same patch it applies (`GET
/api/v1/workloads/:ns/:kind/:name/command?verb=restart|scale|stop|start|undo[&replicas=]` and
`GET /api/v1/apps/:ns/:name/command?verb=update|remove|extend|keep[&hours=&delete_data=]`, both ReadOnly; action replies
carry the same object as `command`). Delete commands are a table in `frontend/src/commands.js`.

## What "not an exact equivalent" means

kubectl would not do the same thing, and a note says why. Some actions have no command at all: Veyron does more than
delete one Kubernetes object (users, budgets, sandboxes and other records, VM access and egress settings, stored images).

- A command reflects the object as it was when shown. Stop, Scale and Undo patches carry the annotations Veyron reads
  later, so `kubectl scale` is not used.
- kubectl uses your own permissions, skips Veyron's checks (protected namespaces, for one) and is not in Veyron's audit log.
- Secret values are never shown: a deploy's Secret is a `kubectl create secret` with `REPLACE_ME`. Env values and
  arguments are shown as `<hidden>` when the name looks like a credential or the value is a URL with a login. A secret
  given under an unremarkable name cannot be recognised: put secrets in `secret_env`.
- Container (Kairon machine) and VM power actions have no command yet.
