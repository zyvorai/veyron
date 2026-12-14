<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# CLI conventions

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

How `veyron` and `kaironctl` behave in scripts and which one to reach for. Command lists: `veyron --help`,
`veyron commands` and `kaironctl --help`. A walk through the day-to-day commands is in
[tutorials/cli-first-hour.md](tutorials/cli-first-hour.md); workstation setup is in
[getting-started.md](getting-started.md#create-a-vm-from-the-cli).

## Which CLI do I use?

`veyron` is the day-to-day CLI for VMs and for the console API. `kaironctl` operates the Kairon control plane and its
Machines directly. A VM in `veyron` and a Machine in `kaironctl` are the same object.

| | `veyron` | `kaironctl` |
|---|---|---|
| Use it to | Create, list, start, stop, clone and delete VMs; templates, profiles, snapshots, backups; `api-serve` and API keys | Install, upgrade, roll back and uninstall Kairon; `doctor`, `diagnose`, `sysdump`, `selftest`; migrations, evacuation, disaster recovery |
| Reaches a guest with | `ssh` (needs an address you can reach) | `ssh`, `scp`, `port-forward` through kairon-ui |
| Needs | A kubeconfig. `logs`, `snapshot-*` and `backup-*` also need `KAIRON_NODE_CONSOLE_TOKEN` | A kubeconfig. `ssh`, `scp` and `port-forward` also need `KAIRON_UI_URL` |

They overlap on create, ls/get, ssh, snapshot and backup. Use `veyron` for those when you run Veyron, so the console and
the API see the same defaults. Install, upgrade, diagnosis and disaster recovery exist only in `kaironctl`.

## Exit codes

- `0`: success.
- `1`: the command ran and failed. `veyron` prints `Error: ...` on stderr and exits 1; `kaironctl` exits 1 on a failure
  too. `kaironctl preflight` also exits 1 when it finds an error (and warnings, with `--strict`).
- `2`: `veyron` rejected the command line itself, for example an unknown subcommand (`veyron completion bash`; the
  command is `completions`).

## Output format

Only some commands take `-o` / `--output`, and the values differ. Check `--help` for the command.

| Family | Commands | Values |
|---|---|---|
| Lists | `veyron list`, `snapshot-list`, `backup-list`, `audit-list`, `security-scan`, `api-routes` | `table` (default), `yaml`, `json` |
| One object | `veyron get`, `template` | `yaml` (default), `json` |
| Manifest while creating | `veyron create` (`--dry-run`), `kaironctl create --dry-run` | `yaml` (default), `json` |
| Environment | `veyron info` | `text` (default), `yaml`, `json` |
| `kaironctl` | `get`, `expose`, `preflight` | see `kaironctl <command> --help` |

`-o` on `veyron export` and `veyron completions` is an output file, not a format.

## Confirmation and `--yes`

`veyron delete`, `snapshot-delete`, `backup-delete` and `profile-delete` ask first; `-y` / `--yes` skips the question,
which you need in scripts. `stop` and `restart` have no such flag. `kaironctl uninstall` refuses while Machines exist
unless you pass `--force`. The one-command installer's `--uninstall` needs `--yes` or a typed confirmation
([install.md](install.md#options)).

## `--dry-run`

- `veyron create --dry-run` prints the manifest and creates nothing. It needs no cluster. `veyron batch` and
  `veyron deploy` also take `--dry-run`.
- `veyron generate` prints a config and never creates anything; `veyron validate FILE` checks a file. Neither has a
  `--dry-run` flag.
- `kaironctl create`, `delete`, `expose`, `upgrade`, `uninstall` and `rollback` take `--dry-run`.
- `kaironctl preflight FILE...` checks Machine manifests offline and never contacts a cluster.

## Three kinds of "logs"

| Command | Shows |
|---|---|
| `veyron logs NAME` | The VM's runtime logs, through the node relay (needs `KAIRON_NODE_CONSOLE_TOKEN`, `VEYRON_KAIRON_NODE_URL` and `VEYRON_KAIRON_NODE_TLS_INSECURE`; see `veyron doctor`) |
| `kubectl -n veyron-system logs deploy/veyron-api` | The Veyron API server |
| `kaironctl logs COMPONENT` | A Kairon component: `controller`, `node`, `ui`, `csi-node` or `csi-controller` |

`veyron logs-query`, `logs-stats` and `logs-patterns` are separate commands; see their `--help`.

## Configuration templates (`config-*`, `diff`, `init`)

Templates are plain YAML files in `<config dir>/veyron/templates/` (`~/.config/veyron/templates/` on Linux), each with a `<name>.meta.json` sidecar holding category, tags and usage.

```
veyron config-save web --file vm.yaml --category web --tags a,b   # writes templates/web.yaml
veyron config-list [--category web] [--tag a] [--sort-by name|usage|created] [-o table|yaml|json]
veyron config-load web [--format yaml|json] [--output out.yaml]   # content only on stdout
veyron config-delete web --yes                                    # fails if the template does not exist
veyron diff a.yaml b.yaml [-o text|yaml|json] [--exit-code]       # nested keys as dotted paths; --exit-code returns 1 when different
veyron init my-app [--project-type dev] [--directory d] [--no-git] [--no-examples] [--force]
```

`config-save` rejects unknown categories and files that are not valid YAML/JSON. `init` writes `veyron.yaml`, `.gitignore`, `examples/basic-vm.yaml` and runs `git init`; it refuses to overwrite existing files without `--force`. `init --ci` is not implemented and fails.

## See also

[reference.md](reference.md) · [operations.md](operations.md) · [troubleshooting.md](troubleshooting.md)
