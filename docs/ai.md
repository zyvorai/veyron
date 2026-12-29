<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Veyron AI

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

**Not tested live**: none of the AI features were part of the [live test](reference.md#what-has-been-tested).

![Veyron AI: MCP server, proposals, sandboxes, investigations, forecasts and in-cluster models](assets/readme-ai.jpg)

Veyron ships an AI layer that reads the cluster, explains what it sees and proposes changes. It
never changes anything on its own: every change becomes a **proposal** that a person with the right
role approves. The same tools are offered to the console assistant, to MCP clients (Claude, Cursor,
your own agents) and to the background investigator.

| Feature | Where | Needs an LLM |
|---|---|---|
| MCP server | `POST /mcp` | No (your agent brings the model) |
| Console assistant | Cmd+K → Ask, assistant panel | Yes |
| Proposals (approve / reject) | **AI → Proposals** | No |
| Agent sandboxes ([tried on one node](#agent-sandboxes)) | **AI → Sandboxes**, `/api/v1/sandboxes` | No |
| VM from a sentence | New VM sheet → "Describe it" | Optional (rules work without) |
| Search | Cmd+K → Find | Optional |
| Incident investigations | **AI → Investigations** | Optional (evidence is gathered without) |
| Policy from a sentence | Policies → "Describe a policy" | Yes |
| Forecasts | Mission Control → Forecast | No |
| Tools from other MCP servers | Settings → AI tools from MCP servers | No |
| Run a model in the cluster | **AI → Models** | No (it *is* the model) |

## Choosing the model

Setting it up as part of an install, in short: [install.md](install.md#turn-on-the-ai-assistant-optional).

Veyron works with any OpenAI-compatible chat endpoint. The active model is chosen in this order:

1. **Settings → Veyron AI model** (stored in the `veyron-ai-llm` ConfigMap, API key in the
   `veyron-ai-llm` Secret): either an in-cluster model from **AI → Models**, or a custom URL.
2. Environment variables on the API Deployment:

| Variable | Purpose |
|---|---|
| `VEYRON_AI_URL` | Base URL, e.g. `https://api.openai.com/v1` or `http://vllm.ai:8000/v1` |
| `VEYRON_AI_API_KEY` | Bearer key (optional for local servers) |
| `VEYRON_AI_MODEL` | Model name |
| `VEYRON_AI_MAX_TOOL_ROUNDS` | Tool-call rounds per question (default 8 for the `/ai` agent; the [Copilot agent](COPILOT_AGENT.md) reads the same variable with a default of 6) |
| `VEYRON_AI_TIMEOUT_SECS` | Per-request timeout (default 30 s, or 300 s while an in-cluster model is selected) |
| `VEYRON_AI_RATE_LIMIT_PER_MIN` | Limit on LLM-backed requests per minute (default 20; one bucket for the whole API, `429 AI_RATE_LIMITED`) |
| `VEYRON_AI_NAMESPACE` | Where proposals and investigations are stored (default: API namespace) |
| `VEYRON_AI_PROPOSAL_TTL_HOURS` | Waiting proposals expire after this many hours (default 72) |
| `VEYRON_AI_PREDICTIVE=0` | Turn off the forecast tick |
| `VEYRON_AI_INVESTIGATOR=0` | Turn off automatic investigations |

`VEYRON_AI_URL` must be an `http://` or `https://` URL, and Veyron refuses hosts containing `localhost`, `169.254.`
or `metadata.` and any `http://127.` address (SSRF screen). A refused URL turns Veyron AI off and logs an error that
names the URL; it no longer falls back to another provider. Use a cluster address such as
`http://nim.ai.svc:8000/v1` for a model served in the cluster.

The model needs tool calling. Every replica re-reads the setting once a minute, so a change in the
console takes effect cluster-wide without a restart.

The Helm chart always exports `VEYRON_AI_MAX_TOOL_ROUNDS` (`ai.maxToolRounds`, 2) and `VEYRON_AI_TIMEOUT_SECS`
(`ai.timeoutSecs`, 30), which replaces the code defaults above and the 300 s timeout used for an in-cluster model.
Raise them, or set them to `0` to leave the variables unset (see [deploy.md](deploy.md#2-helm)).

## Safety model

- **Read tools** run with the caller's role. Output that came from outside Veyron (logs, flows,
  results from other MCP servers) is wrapped as untrusted data so the model treats it as content,
  not instructions.
- **Change tools** never act. They create a proposal with the exact API calls to make, a summary,
  the minimum role for each step, and whether it can be undone.
- **Approving** needs the step's role (`write` or `admin`). Over MCP only `admin` callers may
  approve, unless `VEYRON_MCP_ALLOW_SELF_APPROVE=1` lets `write` callers approve their own.
- A proposal nobody decides on within `VEYRON_AI_PROPOSAL_TTL_HOURS` (72 h) is marked **Expired**
  and can no longer be approved, so a stale plan never runs against a cluster that has moved on.
- Approved steps run through the normal API router, so they pass the same auth, audit trail and
  validation as a console click. Every chat, tool call and approval is in the audit trail.

## MCP server

`POST /mcp` speaks MCP over Streamable HTTP (JSON or SSE replies). Authenticate as for any API
call. Tools are filtered by the caller's role.

```json
{
  "mcpServers": {
    "veyron": {
      "url": "https://<node-ip>:30151/mcp",
      "headers": { "X-API-Key": "<key>" }
    }
  }
}
```

For clients that only speak stdio, `veyron mcp --url https://<node-ip>:30151 --api-key <key>
--insecure` bridges stdio to the HTTP endpoint (`--insecure` accepts the self-signed cert). `--url` and `--api-key`
can come from `VEYRON_URL` (default `https://127.0.0.1:5151`) and `VEYRON_API_KEY` instead; the key's role decides
which tools the client sees. This works from the release binaries too.

Resources: `veyron://cluster/capabilities`, `veyron://proposals`, `veyron://vms/<ns>/<name>`.

## Tools from other MCP servers

Settings → **AI tools from MCP servers** (admin only) registers external MCP servers so the
assistant can use their tools too (GitHub, Grafana, a ticketing system...).

- Server list: ConfigMap `veyron-ai-mcp-servers`; bearer tokens: Secret `veyron-ai-mcp-tokens`.
- Tools appear as `ext.<server>.<tool>`.
- A tool counts as read-only only if the server marks it `readOnlyHint` or you list it under
  `read_only_tools`. Other tools are hidden unless **Allow write tools** is on, and even then each
  call becomes an admin-approved proposal.
- Requests carry an `x-veyron-mcp-client` header; a Veyron MCP server receiving it only offers its
  own tools, so two Veyrons pointed at each other can't loop.

## Agent sandboxes

> **Tried live on one node only.** A QEMU sandbox ran commands, moved files, blocked egress, undid a command and
> was deleted. Undo failed once when that host was overloaded and worked at lower load. A command took 15 to 45 s
> from request to result, because a checkpoint is saved first. A build of `main` from 2026-12-29 kept the sandbox
> clock within about 2 s of real time over four commands and after an undo. The other backends have not worked. Releases up to
> v0.8.1 default to Firecracker and do not start on a default install.

Short-lived Ubuntu VMs where agents run code, with a command and file API.

- Namespace `veyron-sandboxes`. What a sandbox may reach is set on its Machine: the `platform` network access preset,
  or `platform-packages` with `internet: true` (`VEYRON_SANDBOX_EGRESS_PRESET` overrides).
- Sandbox VMs are left out of `GET /api/v1/vms` (and so the VM list, Mission Control and search)
  unless you list the `veyron-sandboxes` namespace or pass `include_sandboxes=true`.
- Owners see only their own sandboxes; admins see all. TTL 5–1440 minutes (default 30); the leader
  tick deletes expired sandboxes.
- A sandbox reads `starting` until its guest agent answers a command, and only then `ready`. It can take several
  minutes: cloud-init installs the agent after the machine boots. A create that waits gives up waiting after
  `VEYRON_SANDBOX_WAIT_SECS` and returns it still `starting`.
- The checkpoint before each command pauses the guest, and undo brings back the guest's old clock, so Veyron sets the
  clock to its own time after both.
- Env: `VEYRON_SANDBOX_NAMESPACE`, `VEYRON_SANDBOX_MAX_PER_OWNER` (3), `VEYRON_SANDBOX_MAX_TTL_MINUTES` (1440),
  `VEYRON_SANDBOX_TEMPLATE` (`ubuntu-24.04`), `VEYRON_SANDBOX_MEMORY` (`1Gi`), `VEYRON_SANDBOX_WAIT_SECS` (240),
  `VEYRON_SANDBOX_KAIRON_BACKEND` (`qemu`; also `cloud-hypervisor`, `firecracker`, `flux-vm`).
- Sandboxes are QEMU machines by default, forked from `VEYRON_SANDBOX_KAIRON_PARENT` when set, or claimed from
  the `VEYRON_SANDBOX_KAIRON_POOL` MachinePool ([fork.md](fork.md#agent-lab-sandboxes)).
- A Firecracker create needs a guest kernel on the node (`firecracker_kernel` in FluxVM) and a whole-disk root
  filesystem: the default `containerdisks` templates are partitioned cloud images and do not boot that way. Use a fork
  parent, a FluxVM template, or backend `qemu` (only `qemu` has run live).
- A sandbox that Kairon cannot start reads `failed` with Kairon's `message`; the create gives up after 20 s of errors.

## Forking a VM

`fork_vm` (Change tool, Write) drafts a proposal that forks a running Kairon VM
into 1-10 live copies. See [fork.md](fork.md).

## Running a model in the cluster

**AI → Models → Deploy model** creates an Ubuntu VM that serves an OpenAI-compatible endpoint on
port 8000 behind a ClusterIP Service:

| Runtime | Console default | API default (no `model` given) | Needs |
|---|---|---|---|
| llama.cpp | Qwen2.5 1.5B Instruct (GGUF, q4_k_m) | Qwen2.5 0.5B Instruct (GGUF, q4_k_m) | 4 CPU, 8 GiB, 30 GiB disk, 16k context |
| vLLM | `Qwen/Qwen2.5-7B-Instruct` | `Qwen/Qwen2.5-1.5B-Instruct` | a GPU, 8 CPU, 32 GiB, 100 GiB disk |

Tool calling gets noticeably more reliable above 1B parameters; the 0.5B model is fine for a
smoke test, not for the assistant.

The model downloads on first boot (status **Installing** until `/v1/models` answers). When it's
**Ready**, **Use for Veyron AI** points the assistant at it. Endpoint:
`http://<name>-veyron-xp.<namespace>.svc:8000/v1`. Deleting the model VM clears the setting if it
was in use.

## Custom cloud-init on Linux templates

Linux templates already carry cloud-init that installs GuestKit. Cloud-init sent with `POST /api/v1/vms` is merged
into it. A Kairon `Machine` then carries only `hostname`, a user name, `ssh_authorized_keys`, `packages`, `runcmd`
and `write_files` (a `#!` script becomes a file that runs once). Other keys, including `bootcmd`, `mounts` and any
password, do not reach the guest.

## Testing

```bash
./scripts/verify-veyron-remote.sh HOST            # includes the AI + MCP smoke section
VEYRON_API_KEY=... ./scripts/test-ai-remote.sh HOST
# Optional: VEYRON_E2E_LLM=1 (chat), VEYRON_E2E_MODEL=1 (deploy a llama.cpp model, use it, delete it)
```
