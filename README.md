<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/social/veyron-banner-dark.png">
  <img src="docs/social/veyron-banner-light.png" width="840" alt="Veyron: Virtual machines on Kubernetes. Console, API and CLI, on Kairon and KVM.">
</picture>

[![CI](https://github.com/zyvorai/veyron/actions/workflows/ci.yml/badge.svg)](https://github.com/zyvorai/veyron/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/zyvorai/veyron?label=release&color=0071e3)](https://github.com/zyvorai/veyron/releases)
[![License: Zyvor Production Licence v2.0](https://img.shields.io/badge/license-Zyvor_Production_Licence_v2.0-0071e3)](LICENSE)

[Quickstart](#quickstart) &nbsp;·&nbsp; [Documentation](docs/README.md) &nbsp;·&nbsp; [Website](https://zyvorai.github.io/veyron/) &nbsp;·&nbsp; [Client overview (PDF)](docs/Veyron-Client-Overview.pdf)

</div>

![Veyron Mission Control on a single-node test install: machines running, host CPU, VM memory and alerts.](docs/assets/console-mission.png)

Veyron is a browser console, an HTTPS API and a CLI for virtual machines on Kubernetes, in one Rust binary.
Underneath, [Kairon](https://github.com/zyvorai/zyvor-kairon) and [FluxVM](https://github.com/zyvorai/zyvor-fluxvm)
run each VM on KVM, with no `virt-launcher` pod and no libvirt.

<a id="option-1-the-binary"></a>

## Quickstart

You need a Kubernetes cluster with [Kairon](docs/getting-started.md#1-install-kairon), [FluxVM](https://github.com/zyvorai/zyvor-fluxvm#quickstart) on each VM host, and `/dev/kvm` on those hosts.

Download and check the latest release binary (also `linux-arm64`, `darwin-amd64`, `darwin-arm64`):

```bash
A=linux-amd64
curl -fsSLO https://github.com/zyvorai/veyron/releases/latest/download/veyron-$A
curl -fsSLO https://github.com/zyvorai/veyron/releases/latest/download/SHA256SUMS
grep " veyron-$A\$" SHA256SUMS | sha256sum -c -        # macOS: shasum -a 256 -c -
sudo install -m 0755 veyron-$A /usr/local/bin/veyron
```

Then run the API and console. Veyron reads your kubeconfig (`KUBECONFIG`).

```bash
umask 077; mkdir -p ~/.config/veyron && cd ~/.config/veyron
{
  printf 'VEYRON_API_KEY=%s\n' "$(openssl rand -hex 24)"        # required, or every request answers 503
  printf 'VEYRON_JWT_SECRET=%s\nVEYRON_JWT_ISSUER=veyron\n' "$(openssl rand -hex 32)"   # needed for console sign-in
  printf 'VEYRON_BOOTSTRAP_ADMIN_PASSWORD=%s\n' "$(openssl rand -hex 16)"   # the console password for user admin
} > api.env                                              # secrets live in this file, not on a command line
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=localhost -keyout tls.key -out tls.crt   # self-signed, for a first try
set -a; . ./api.env; set +a
# from a source build, use target/release/veyron in place of veyron
veyron api-serve --host 127.0.0.1 --port 5151 --tls --tls-cert tls.crt --tls-key tls.key
# console: https://127.0.0.1:5151/console   user admin, password from api.env (omit --tls only behind a TLS-terminating proxy)
```

The full walkthrough, with check commands and what to add so the console, logs and snapshots work, is
[docs/install.md, path 1](docs/install.md#path-1-release-binary).

Other ways in: [Helm or manifests](docs/install.md#path-2-in-the-cluster-helm-or-manifests),
[build on a node and deploy](docs/cluster-quickstart.md), or a
[one-command installer for a bare server](docs/install.md#path-3-one-command-on-a-bare-server) (its logic is tested
with fakes; it has not been run for real).

## What you get

| Feature | What it does |
|---|---|
| **Templates and console** | Pick a Linux or Windows template and a size, boot, then open the VM's screen in the browser. |
| **Day-2 operations** | Hotplug, bulk actions, node maintenance, guest patching, disk reclaim and self-healing, as buttons and API calls. |
| **Protection** | Snapshots, clones, backups and DR failback. Ceph snapshots and S3 backups need [Atlas](https://github.com/zyvorai/zyvor-atlas). |
| **Access** | Admin, write and read-only roles, API keys, local accounts, and OIDC bearer tokens on the API. [Single sign-on](docs/sso.md) |
| **Security** | SOC detections, such as public RDP and SSH or policy gaps, with SIEM export. [SOC](docs/soc.md) |
| **Migration** | [h2kvm](https://github.com/zyvorai/zyvor-h2kvm) repairs a guest offline and boots it as a Kairon `Machine`. [Migrate](docs/migrate.md) |
| **Veyron AI** | An MCP server, investigations and forecasts. Every change is a proposal a person approves. [AI](docs/ai.md) |

[More screens and tasks](docs/tour.md)

## How it works

![The stack: Veyron on top, the Kubernetes API, Kairon, FluxVM, four hypervisors, and Linux KVM on your hardware.](docs/assets/readme-stack.jpg)

Veyron keeps no database: VM state lives in Kubernetes `Machine` resources and settings in ConfigMaps and Secrets.
[Architecture](docs/architecture.md) · [eBPF VM networking](docs/ebpf.md)

In a one-node comparison with KubeVirt v1.9.0 on 2026-10-04, five VMs started at once reached SSH in a median 24.8 s on
Kairon and 184.7 s on KubeVirt, and the idle control plane held 63 MiB against 905 MiB. Per-VM memory is the same, and
the raw output is not published. [Full comparison and limits](docs/why-not-kubevirt.md)

<a id="uninstall"></a>

## Documentation

| Topic | Pages |
|---|---|
| **Start** | [Getting started](docs/getting-started.md) · [Install](docs/install.md) · [Upgrade](docs/upgrade.md) · [Uninstall](docs/uninstall.md) |
| **Use** | [CLI](docs/cli.md) · [API](docs/api.md) · [Operations](docs/operations.md) · [Troubleshooting](docs/troubleshooting.md) · [Several clusters](docs/multicluster.md) |
| **Understand** | [Architecture](docs/architecture.md) · [Deploy and production checklist](docs/deploy.md) · [Every page, by task](docs/README.md) |
| **More** | [Build from source](docs/build.md) · [Contributing](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Changelog](CHANGELOG.md) |

## Maturity

The December 2026 live test covered one node (k3s, Ubuntu 26.04, KVM). It is not a production or multi-node
certification. Live migration, checkpoint restore, multi-node and HA, backups, GPU, SSO and backends other than QEMU
were not covered. Agent sandboxes fail on a default install. [Tested list, known issues and status by area](docs/maturity.md)

## License

**Free, with no order** ([Veyron Free Use Addendum](FREE-USE-ADDENDUM.md)): evaluate on any number of nodes for 60 days (no production use), or run up to 3 nodes, production included. This applies where other text here says a paid order is needed.

Veyron is source-available under the **[Zyvor Production Licence v2.0](LICENSE)** (SPDX `LicenseRef-Zyvor-Production-2.0`, also in [LICENSES/](LICENSES/LicenseRef-Zyvor-Production-2.0.txt); see [NOTICE](NOTICE)).

- Under the [Free Use Addendum](FREE-USE-ADDENDUM.md), evaluation is free for 60 days on any number of nodes (no production use), and use on up to 3 nodes for your own internal operations, production included, is free; beyond that a paid Order is needed.
- **Production use beyond 3 nodes (see the [Free Use Addendum](FREE-USE-ADDENDUM.md)) needs a paid Order** from Zyvor AI Labs: INR 67,999 per node per year including 18% GST in India, or USD 686 per node per year excluding tax elsewhere; a node is one server with up to 2 sockets. That covers production clusters, customer workloads, SaaS, managed services, OEM and redistribution, with support options to match.

Buy / get a quote: [zyvor.dev/buy](https://zyvor.dev/buy#veyron) · [sales@zyvor.dev](mailto:sales@zyvor.dev?subject=Veyron). Prices: INR incl. 18% GST in India; US dollars excl. tax elsewhere (VAT, GST or sales tax added where applicable). Pay online by UPI, card or netbanking where a buy page exists; international cards work (charged in rupees). Orders of USD 5,000 or more and quotes are invoiced in USD through Skydo. Custom pricing: contact [sales@zyvor.dev](mailto:sales@zyvor.dev).

Talk to us: [zyvor.dev](https://zyvor.dev). Bugs and feature requests: [GitHub Issues](https://github.com/zyvorai/veyron/issues).

