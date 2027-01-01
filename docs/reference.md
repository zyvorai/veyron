<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Reference

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

Where to look up routes, settings and commands, and how far each part has been tested.

## Main pages

Every guide, by task, is in the [documentation index](README.md).

| Section | Pages |
|---|---|
| Install | [install.md](install.md) (bare server) · [deploy.md](deploy.md) (existing cluster, Helm, binaries) |
| First machine | [getting-started.md](getting-started.md) |
| Everyday operations | [operations.md](operations.md) · [kairon-ops.md](kairon-ops.md) |
| Troubleshooting | [troubleshooting.md](troubleshooting.md) |
| Guides | [windows.md](windows.md) · [migrate.md](migrate.md) · [gpu.md](gpu.md) · [fork.md](fork.md) · [multi-site.md](multi-site.md) · [ebpf.md](ebpf.md) |
| Access and security | [sso.md](sso.md) · [soc.md](soc.md) · [setura.md](setura.md) · [SECURITY.md](../SECURITY.md) |
| AI | [ai.md](ai.md) · [COPILOT_AGENT.md](COPILOT_AGENT.md) |
| Integrations and Mac | [integrations.md](integrations.md) · [macos-app.md](macos-app.md) · [macos-server.md](macos-server.md) |
| Reference | [cli.md](cli.md) · [api.md](api.md) · [architecture.md](architecture.md) · [console-coverage.md](console-coverage.md) · [enterprise-workflows.md](enterprise-workflows.md) |
| Project | [CHANGELOG.md](../CHANGELOG.md) · [CONTRIBUTING.md](../CONTRIBUTING.md) |

## Settings

| What | Where it is documented |
|---|---|
| `veyron api-serve` flags and server environment variables | [deploy.md](deploy.md#release-binaries) |
| Credentials and bootstrap admin | [getting-started.md](getting-started.md#default-credentials) |
| Installer options | [install.md](install.md#options) |
| Helm values | [values.yaml](../charts/veyron/values.yaml) and the [chart README](../charts/veyron/README.md) |
| Node relay, image store, image cache | [deploy.md](deploy.md#kairon-settings) |
| SSO (`VEYRON_OIDC_*`) | [sso.md](sso.md#settings) |
| AI (`VEYRON_AI_*`) | [ai.md](ai.md#choosing-the-model) and [COPILOT_AGENT.md](COPILOT_AGENT.md#configuration) |
| Sandboxes (`VEYRON_SANDBOX_*`) | [ai.md](ai.md#agent-sandboxes) and [fork.md](fork.md#agent-lab-sandboxes) |
| Integrations (Prometheus, Atlas, Netra and others) | [integrations.md](integrations.md#reference) |
| SIEM and SOAR | [soc.md](soc.md#siem-export) |
| Network access and lifecycle defaults | [kairon-ops.md](kairon-ops.md#defaults) |

## API and CLI

- Routes, authentication, roles, errors and limits: [api.md](api.md). The server also serves
  `GET /api/openapi.json`; `veyron api-routes` and `veyron api-spec` print the route table and OpenAPI document offline.
- [cli.md](cli.md) covers CLI conventions: which CLI to use, exit codes, `-o`, `--yes`, `--dry-run` and the three `logs`.
- `veyron --help` lists the CLI. Global flags `--namespace`, `--kubeconfig` and `--config` go before the subcommand.
  VM commands such as `create`, `list`, `start`, `stop`, `clone` and `delete` use your kubeconfig, not the API.

## What has been tested

| Level | Covers |
|---|---|
| **Tested live** on a single node (k3s, Ubuntu 26.04, KVM) | Create, VNC console, restart, pause and unpause, clone, delete, checkpoint save, Network access page and its reachability check, compliance and findings, audit trail, health checks, GitOps preview |
| **Not tested live** | Everything else. Many parts have automated tests against mock servers; that shows the logic, not behaviour on a real cluster. Individual pages note older, narrower checks where they exist |
| **Known not to work** | [Known issues](troubleshooting.md#known-issues) |

Multi-node behaviour, live migration, checkpoint restore, disk snapshots, backups, GPUs, Windows guests, SSO,
integrations and the macOS paths are all outside the live test above.
