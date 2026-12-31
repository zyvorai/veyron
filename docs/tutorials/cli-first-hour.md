# Tutorial: your first hour with the `veyron` command line

[Getting started](../getting-started.md) takes you through installing Kairon and Veyron and creating a machine in the
console. This page is for the other half: the `veyron` command line. It follows one machine from the first command to
deleting it, and ends with the problems a new user hits most, with the exact messages and what to do about each.

You will:

1. **Start**: point the CLI at a cluster and check it works.
2. **Test**: create a small machine and check it is healthy.
3. **Manage**: stop, start, restart, snapshot, export and watch it.
4. **Troubleshoot**: read the errors you are most likely to see.

## Before you start

You need:

- A cluster where Kairon and Veyron are installed ([getting started](../getting-started.md), steps 1 and 2).
- The `veyron` binary. Release binaries (`veyron-linux-amd64`, `veyron-linux-arm64`, `veyron-darwin-amd64`,
  `veyron-darwin-arm64`) are on the [releases page](https://github.com/zyvorai/veyron/releases); see
  [deploy](../deploy.md#release-binaries) for checking the download against `SHA256SUMS`.
- A kubeconfig that reaches the cluster. The CLI talks to the Kubernetes API directly; it does not need the web console.

Two settings decide *where* the CLI works. Both can be set in the environment:

| Setting | Flag | Environment | Default |
|---|---|---|---|
| Namespace | `--namespace NAME` | `VEYRON_NAMESPACE` | `default` |
| Kubeconfig | `--kubeconfig PATH` | `KUBECONFIG` | the usual `~/.kube/config` |

The namespace flag has no short form: `-n` is rejected with `unexpected argument '-n' found`. Put the flag before the
subcommand (`veyron --namespace prod list`) or export the variable once:

```bash
export VEYRON_NAMESPACE=default
export NO_COLOR=1        # plain output, easier to paste into a ticket
```

## 1. Start

```console
$ veyron version
veyron 0.8.1
$ veyron doctor
```

`veyron doctor` ("Diagnose environment and connectivity") is the first thing to run on a new machine and the first
thing to send in a bug report. If it cannot reach the cluster, stop here and fix that; see
[Troubleshoot](#4-troubleshoot).

Look at what you can create from:

```console
$ veyron templates          # almalinux, centos, debian, fedora, opensuse, rocky, ubuntu, windows (and their versions)
$ veyron profiles           # CPU/memory/disk sizes; sizing only, see the note it prints
```

`profiles` lists sizing presets; for a machine's *running* state use `veyron status NAME`.

## 2. Test: create a machine and check it

```console
$ veyron create demo -t ubuntu --cpus 1 --memory 1Gi
```

Then look at it three ways:

```console
$ veyron list               # lists the VMs in the namespace
$ veyron status demo        # live state; add --watch to keep refreshing
$ veyron health demo        # health check of the running VM; add --detailed for each check
```

The phase column shows where the machine is in its lifecycle; a guest can take a little longer than the phase to
accept logins, so give a fresh machine a minute before you try `veyron ssh`.

If the machine needs a cloud-init file or its own disk size, `veyron create --help` lists `--cloud-init`, `--disk-size`
and `--storage-class`.

## 3. Manage

### Power

```console
$ veyron stop demo
$ veyron start demo
$ veyron restart demo
```

If a command seems slow, run `veyron status demo` before you repeat it: the operation may still be in progress.
`veyron pause demo` and `veyron unpause demo` suspend and resume without a shutdown.

### Snapshots

```console
$ veyron snapshot-create demo --name before-upgrade --description "clean state"
$ veyron snapshot-list demo
$ veyron snapshot-restore before-upgrade --in-place --start    # over the original machine (asks first)
$ veyron snapshot-restore before-upgrade --target demo-copy      # or into a new one (disk snapshots only)
```

`--in-place` overwrites the existing VM from the snapshot; check the name twice before you use it.

### Export the configuration

```console
$ veyron export demo -o demo.yaml
$ veyron validate demo.yaml
$ veyron export demo --machine        # as a Kairon Machine manifest, to stdout
```

`veyron create demo-2 --from-file demo.yaml` builds a machine from a file.

### Events

```console
$ veyron event-list --vm demo          # this VM's events, newest first
$ veyron event-recent --limit 10       # the namespace's latest
$ VEYRON_NAMESPACE=all veyron event-recent --limit 5    # every namespace
$ veyron event-list -o json | jq .     # also -o yaml
```

Events are the cluster's own (`PhaseRunning`, `PhaseHalted`, warnings), kept for about an hour. A machine you just
created has one or two; one that failed has a `Warning` row that says why.

### Clean up

```console
$ veyron delete demo --yes
```

Without `--yes` it asks first. The machine can take a few seconds to disappear from `veyron list`.

## 4. Troubleshoot

Run `veyron doctor` first. Then look up the message.

| You see | What it means | What to do |
|---|---|---|
| `Failed to connect to Kubernetes: failed to infer config…` with the hint `Check that the --kubeconfig path is correct` | No kubeconfig, or it points nowhere. `veyron doctor` shows the cluster connection as `✗ FAILED` and skips the other checks. | Set `KUBECONFIG` or pass `--kubeconfig`. Check with `kubectl cluster-info`. |
| `error: unexpected argument '-n' found` | The CLI has `--namespace`, not `-n`. | `veyron --namespace NAME list` or `export VEYRON_NAMESPACE=NAME`. |
| `veyron list` is empty but you created a VM | You are looking in a different namespace. | Check `VEYRON_NAMESPACE`; the default is `default`. |
| `No events for VM 'x' in namespace 'default'` | No events in the last hour, or another namespace. | Set `VEYRON_NAMESPACE=<namespace>` (or `all`). |
| `start`, `stop` or `restart` seems stuck | The guest has not finished yet. | `veyron status NAME --watch`; do not repeat the command while it is still moving. |
| `veyron network-list` complains about a missing argument | It lists one VM's interfaces. | `veyron network-list demo`. |
| A machine does not reach Running | Kairon could not start it. | `veyron event-list --vm NAME` for the reason; `kaironctl describe machine NAME` for the full status. |

`veyron preflight` is a different check: it looks at the local configuration for `api-serve` (offline) and is not needed
on a plain client.

If you are stuck, collect this and attach it to the report:

```console
$ veyron version
$ veyron doctor
$ veyron status NAME
$ veyron event-list --vm NAME -o json
```

More: [troubleshooting](../troubleshooting.md) (cluster-side problems), [operations](../operations.md) and the
[CLI reference](../reference.md).

## How this page was checked

The commands and flags were checked against the `--help` of the 0.8.1 release binary, which was also used for `version`
and the rejected `-n`. The kubeconfig, `doctor`-without-a-cluster and event messages were run with 0.7.0; the lifecycle commands were run against a
single-node k3s demo cluster during release testing. Sample output is deliberately not shown where it was not
captured for this page: run the commands and trust what your build prints. `veyron --help` is the authority on flags.
