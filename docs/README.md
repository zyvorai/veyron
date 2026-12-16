<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Veyron documentation

Veyron is the command center for virtual machines on Kubernetes: a web console, an HTTPS API and
a CLI in one Rust binary, driving [Kairon](https://github.com/zyvorai/zyvor-kairon) `Machine`s through the
Kubernetes API.

| Goal | Guide |
|---|---|
| Install on one bare server with one command | [install.md](install.md) |
| Install and create a first VM | [getting-started.md](getting-started.md) |
| Learn the `veyron` command line: start, test, manage, troubleshoot | [tutorials/cli-first-hour.md](tutorials/cli-first-hour.md) |
| CLI conventions: `veyron` or `kaironctl`, exit codes, `-o`, `--yes`, `--dry-run`, the three `logs` | [cli.md](cli.md) |
| Day-to-day operations | [operations.md](operations.md) |
| When something fails | [troubleshooting.md](troubleshooting.md) |
| Reference | [reference.md](reference.md) |
| Run Veyron, Kairon and FluxVM together on one Apple Silicon Mac | [macos-server.md](macos-server.md) |
| How the pieces fit | [architecture.md](architecture.md) |
| Deploy to a cluster, Helm, client tarball, trial builds | [deploy.md](deploy.md) |
| Serve the console at a hostname through the Setura gateway (optional) | [setura.md](setura.md) |
| API keys, roles, routes | [api.md](api.md) |
| Failover check and VM protection report (read-only) | [failover-protection.md](failover-protection.md) |
| Time Machine: cluster flight recorder, what changed and when (read-only) | [timeline.md](timeline.md) |
| What the web console can do, what it cannot yet, and decisions for the owner | [console-coverage.md](console-coverage.md) |
| Node load, suggested VM moves and optional automatic balancing (fixture-verified) | [balancer.md](balancer.md) |
| Single sign-on with Keycloak, Okta, Auth0 or Azure AD | [sso.md](sso.md) |
| Migrate VMs from VMware, Hyper-V, Azure (h2kvm) | [migrate.md](migrate.md) |
| GPU virtual machines | [gpu.md](gpu.md) |
| Windows guests and golden images | [windows.md](windows.md) |
| Image catalog, uploads, ISO installs | [api.md § Images on Kairon](api.md#images-on-kairon) |
| eBPF on every VM: network policy, drops, live-migration conntrack | [ebpf.md](ebpf.md) |
| Two racks or two sites | [multi-site.md](multi-site.md) |
| Kairon and FluxVM operations: relay routes, per-VM network access, lifecycle, fleet objects | [kairon-ops.md](kairon-ops.md) |
| Live-fork a running VM; agent sandboxes | [fork.md](fork.md) |
| Durable power operations, tenant quotas, namespace authorization | [enterprise-workflows.md](enterprise-workflows.md) |
| Release binaries, checksums, the private container image | [deploy.md § Release binaries](deploy.md#release-binaries) · [deploy.md § Container image](deploy.md#container-image) |
| What changed in each release | [../CHANGELOG.md](../CHANGELOG.md) |
| Security operations (detections, SIEM export) | [soc.md](soc.md) |
| AI assistant, MCP, proposals, sandboxes, in-cluster models | [ai.md](ai.md) |
| Copilot agent: search, plan, approve, execute (API) | [COPILOT_AGENT.md](COPILOT_AGENT.md) |
| Veyron for macOS: native app, signing and notarization | [macos-app.md](macos-app.md) |
| Prometheus, Atlas, Netra, Paqtra, Copilot and more | [integrations.md](integrations.md) |

**Status.** Kairon is Veyron's only VM engine (Machines on FluxVM). KubeVirt and CDI support has been
removed. What has been tested, and known issues: [README § Maturity](../README.md#maturity).
