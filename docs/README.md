<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Veyron documentation

Veyron is the command center for virtual machines on Kubernetes: a web console, an HTTPS API and
a CLI in one Rust binary, driving [Kairon](https://github.com/zyvorai/zyvor-kairon) `Machine`s through the
Kubernetes API.

| Goal | Guide |
|---|---|
| Install Veyron: which path to pick, the tested release-binary path, in a cluster (public image), one bare server | [install.md](install.md) |
| Connect Veyron to Kairon: relay Secret, Helm and NetworkPolicy gaps | [install.md § How Veyron connects to Kairon](install.md#how-veyron-connects-to-kairon) |
| Turn on the AI assistant (any OpenAI-compatible endpoint with tool calling) | [install.md § AI](install.md#turn-on-the-ai-assistant-optional) · [ai.md](ai.md) |
| Install Kairon, sign in and create a first VM | [getting-started.md](getting-started.md) |
| Upgrade or roll back Veyron | [upgrade.md](upgrade.md) |
| Uninstall Veyron | [install.md § Uninstall](install.md#uninstall) |
| Several clusters: the Clusters page, switching context, limits | [multicluster.md](multicluster.md) |
| Learn the `veyron` command line: start, test, manage, troubleshoot | [tutorials/cli-first-hour.md](tutorials/cli-first-hour.md) |
| CLI conventions: `veyron` or `kaironctl`, exit codes, `-o`, `--yes`, `--dry-run`, the three `logs` | [cli.md](cli.md) |
| Day-to-day operations | [operations.md](operations.md) |
| When something fails | [troubleshooting.md](troubleshooting.md) |
| Reference | [reference.md](reference.md) |
| A tour of the screens and tasks | [tour.md](tour.md) |
| What has been tested, status by area, known issues | [maturity.md](maturity.md) |
| Build from source | [build.md](build.md) |
| Apps: run containers and Helm releases, and connect them to VMs | [apps.md](apps.md) |
| Off-hours power schedules for machines | [machine-offhours.md](machine-offhours.md) |
| Run Veyron, Kairon and FluxVM together on one Apple Silicon Mac | [macos-server.md](macos-server.md) |
| How the pieces fit | [architecture.md](architecture.md) |
| Deploy to a cluster, Helm, client tarball, trial builds | [deploy.md](deploy.md) |
| Run on EKS, GKE, AKS or k3s on a cloud VM: ingress, TLS, relay, OIDC, limits (unverified on a cloud) | [cloud-deployment.md](cloud-deployment.md) |
| Serve the console at a hostname through the Setura gateway (optional) | [setura.md](setura.md) |
| API keys, roles, routes | [api.md](api.md) |
| Failover check and VM protection report (read-only) | [failover-protection.md](failover-protection.md) |
| Time Machine: cluster flight recorder, what changed and when (read-only) | [timeline.md](timeline.md) |
| Show the command: the kubectl equivalent of console actions | [show-command.md](show-command.md) |
| Why is it stuck: Pending, Terminating, crash loop and image pull causes | [why-stuck.md](why-stuck.md) |
| What a stop, restart or delete would affect | [blast-radius.md](blast-radius.md) |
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
| Release binaries, checksums, the public container image | [deploy.md § Release binaries](deploy.md#release-binaries) · [deploy.md § Container image](deploy.md#container-image) |
| Alerts and notification channels | [alerting.md](alerting.md) |
| VM autoscaler · balancer · machine groups · leases and health score | [autoscaler.md](autoscaler.md) · [balancer.md](balancer.md) · [machine-groups.md](machine-groups.md) · [machine-leases-health.md](machine-leases-health.md) |
| Change approvals and maintenance windows · closed-loop remediation · patch center | [change-approvals.md](change-approvals.md) · [remediation.md](remediation.md) · [patch-center.md](patch-center.md) |
| Compliance frameworks (PCI DSS, HIPAA, SOC 2) | [compliance-frameworks.md](compliance-frameworks.md) |
| Content library, cluster blueprints, git template sync | [content-library.md](content-library.md) |
| Create preflight (nodes with room, quota left, cost) | [create-preflight.md](create-preflight.md) |
| Disaster recovery plans · guided restore · Veyron state backup | [dr-plans.md](dr-plans.md) · [guided-restore.md](guided-restore.md) · [state-backup.md](state-backup.md) |
| Identity (SSO button, sessions, SCIM) · two-step verification | [identity.md](identity.md) · [mfa.md](mfa.md) |
| Batch live migration · manual node fencing · multi-hypervisor discovery | [migrate-batch.md](migrate-batch.md) · [node-fencing.md](node-fencing.md) · [multi-hypervisor-discovery.md](multi-hypervisor-discovery.md) |
| SLA dashboard and status page | [sla-status.md](sla-status.md) |
| SDKs and the Ansible collection | [sdks.md](sdks.md) |
| What changed in the current release | [../CHANGELOG.md](../CHANGELOG.md) |
| Security operations (detections, SIEM export) | [soc.md](soc.md) |
| AI assistant, MCP, proposals, sandboxes, in-cluster models | [ai.md](ai.md) |
| Copilot agent: search, plan, approve, execute (API) | [COPILOT_AGENT.md](COPILOT_AGENT.md) |
| Veyron for macOS: native app, signing and notarization | [macos-app.md](macos-app.md) |
| Prometheus, Atlas, Netra, Paqtra, Copilot and more | [integrations.md](integrations.md) |

**Status.** Kairon is Veyron's only VM engine (Machines on FluxVM). KubeVirt and CDI support has been
removed. What has been tested, and known issues: [Maturity](maturity.md).
