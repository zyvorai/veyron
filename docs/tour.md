# A tour of Veyron

Screens, day-to-day tasks, Veyron AI and the products around it.

[Back to the README](../README.md)

## Screens

![Mission Control: machines running, host CPU, VM memory and alerts above a live fleet map](assets/console-mission.png)

| Virtual machines | VM details |
|---|---|
| ![Virtual machines list: status, vCPU, memory, host and address](assets/console-vms.png) | ![VM details panel: CPU, memory, guest OS, host, address, and Console, Stop, Pause actions](assets/console-dark.png) |
| **Veyron AI** | **Clusters** |
| ![Veyron AI panel with suggested questions and a built-in advisor answer](assets/console-ai.png) | ![Known clusters: demo and demo-b healthy, dev marked No Kairon](assets/console-clusters.png) |

- **A live fleet map.** Mission Control opens with the health headline, host CPU and VM memory, and every host with its VMs around the control plane.
- **A details panel from any row.** Open a VM without leaving the list: usage, guest OS, host, address, then Console, Stop, Pause or More.
- **Ask about your fleet.** The assistant panel offers questions for the VM you are looking at. With no model configured it answers from the built-in advisors and says so; every change it wants to make is a proposal you approve.
- **More than one cluster.** The Clusters page syncs each kubeconfig context, shows its health, VM and node counts, and switches the console to it (admins). A cluster without Kairon is labelled **No Kairon**, not "Unreachable". Accounts and API keys always stay on the home cluster, so switching does not sign anyone out.

A top nav with mega-menus, a ⌘K palette for everything, and a dark theme by default. Screenshots are from a single-node test install, not a mock-up.

## What you can do with it

| When this happens… | Veyron gives you… |
|---|---|
| Your team needs VMs but nobody wants to hand-write YAML | **Templates and a console.** Ubuntu 26.04, Debian 13, Fedora 44, EL10, Windows Server 2025 and 11: pick, size, boot, then open its screen in the browser. |
| Day 2 means a pile of scripts | **Day-2 operations as buttons and API calls:** hotplug, bulk actions, node maintenance, guest patching, disk reclaim, self-healing. |
| A bad upgrade or a deleted disk turns into an outage | **Snapshots, clones, backups and DR failback**, plus Ceph snapshots and off-cluster S3 backups through [Atlas](https://zyvor.dev). |
| GPU and Windows workloads don't fit generic tooling | **GPU passthrough with a live-migration guard**, and Windows golden images with sysprep and RDP guardrails. |
| You need ISOs and golden images | **An image catalog on Kairon:** upload ISOs and disk images from the console or API, publish versioned `MachineImage`s, install Windows or Linux from an ISO, and keep root disks on a PVC. |
| Everyone shares one admin password | **Admin, write and read-only roles**, multiple keys, local accounts and OIDC SSO with Keycloak, Okta, Auth0 or Azure AD. |
| Security finds exposed VMs after the fact | **A built-in SOC:** detections for public RDP and SSH, policy gaps and drift, export to Elastic, Splunk, Sentinel and QRadar. |
| You're leaving VMware, Hyper-V or Azure | **VM import:** [h2kvm](https://github.com/zyvorai/zyvor-h2kvm) fixes each guest offline and `--deploy-kairon` boots it as a Kairon `Machine` through `POST /api/v1/imports`. Or use the console's import form. |
| You want AI help without giving a bot the keys | **Veyron AI:** an MCP server, incident investigations and forecasts, where every change is a proposal a human approves. |

![Capabilities at a glance: Run, Protect, Observe, Secure, Veyron AI](assets/readme-capabilities.jpg)

Veyron keeps no database: VM state lives in Kubernetes, settings in labeled ConfigMaps, and anything the engine can't do returns `501` with a reason, never a fake success. Details: [docs/architecture.md](architecture.md).


## Veyron AI

An operator that asks first: it reads your cluster with your permissions, investigates failures on its own, and turns every change into a proposal a human approves.

![Veyron AI: MCP server, proposals, sandboxes, investigations, forecasts and in-cluster models](assets/readme-ai.jpg)

- **Use it from any agent.** Point Claude, Cursor or your own agent at `https://<node-ip>:30151/mcp` with an API key. Tools are filtered by role, and tools from your other MCP servers can be added too. [Setup](ai.md#mcp-server)
- **Nothing changes by itself.** Change tools draft proposals with the exact API calls, the role required and whether they can be undone. Approval runs them through the normal API and audit trail. [Safety model](ai.md#safety-model)
- **Sandboxes and models in your cluster.** Agents run code in disposable VMs with no network by default, and one click serves llama.cpp or vLLM so nothing leaves your network. [Sandboxes](ai.md#agent-sandboxes) · [Models](ai.md#running-a-model-in-the-cluster) · Sandboxes have been tried live on one node only ([known issues](maturity.md#known-issues))

## Part of the Zyvor stack

| Product | Role next to Veyron |
|---|---|
| **Veyron** | The console, API and CLI for VMs on Kubernetes |
| **[Kairon](https://github.com/zyvorai/zyvor-kairon)** | The VM engine: `Machine`s on FluxVM and KVM, without KubeVirt |
| **[h2kvm](https://github.com/zyvorai/zyvor-h2kvm)** | Offline guest repair and conversion from vSphere, ESXi, Azure and disk files, landing on Kairon via Veyron |
| **[FluxVM](https://github.com/zyvorai/zyvor-fluxvm)** | The VMM layer under Kairon: QEMU, Cloud Hypervisor, Firecracker and its own hypervisor behind one REST API |
| **[Kryton](https://github.com/zyvorai/zyvor-kryton)** | Machine API for lab and edge Windows/Linux hosts (dockur, libvirt), plus checksum-pinned golden images |
| **[Atlas](https://github.com/zyvorai/zyvor-atlas)** | Storage control plane: Ceph snapshots, clones and S3 backups for VM disks |
| **[Netra](https://github.com/zyvorai/zyvor-netra)** | eBPF network observability: flows, drops, VM lockdown |
| **[Paqtra](https://github.com/zyvorai/zyvor-paqtra)** | Cilium flow history, explained drops, policy posture |
| **[GuestKit](https://github.com/zyvorai/zyvor-guestkit)** | In-guest agent: evidence, diagnosis and repair |

→ [zyvor.dev](https://zyvor.dev)
