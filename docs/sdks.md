<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# SDKs and Ansible collection

[Docs home](README.md) · [API](api.md) · [Integrations](integrations.md)

Python and Go clients and an Ansible collection for the Veyron REST API. They live in the repository
under `integrations/` and are not published anywhere (no PyPI, Go proxy tag or Galaxy upload).

**Tested against a fake API, not verified against a live Veyron.** Every test talks to a fake HTTP server. The fake payloads
are now checked against the schemas derived from the handler types, but nothing has been compared with a running server
(status text, error codes and the free-form machine detail are unchecked).

| Path | What |
|---|---|
| `integrations/spec/veyron-openapi.json` | OpenAPI 3.0.3 document emitted by the server (`veyron api-spec`), checked in; a Rust test fails when it is stale |
| `integrations/sdk/generate.py` | Deterministic generator: spec to Python and Go models and operations (`--check` fails if they are stale) |
| `integrations/sdk/python/` | `veyron_sdk`, synchronous, standard library only, pytest |
| `integrations/sdk/go/` | package `veyron`, standard library only, `go test` with `httptest` |
| `integrations/ansible/` | collection `zyvorai.veyron`: `veyron_machine`, `veyron_machine_info`, `veyron_snapshot` |

## Where the spec comes from

The spec is no longer hand-written. `veyron api-spec` (and `GET /api/openapi.json`) emit it from
`src/api/openapi_contract.rs`. Request and response schemas for machines, snapshots, nodes, network attachments
and health are derived (schemars) from the Rust types the handlers deserialize and serialize (`CreateVmRequest`,
`VmInfo`, `SnapshotRecord`, `NodeItem`, `NadRecord`, and the result structs in `src/api/contract_types.rs`, which
the handlers now return instead of `json!` literals). Events and RDP operations are still listed by hand in
`src/api/openapi.rs` and merged in; the SDKs do not wrap them.

Rust tests (`cargo test --lib openapi_contract`) fail when:

- a documented path is not mounted in the real router (auth middleware included) or is mounted with different methods
  (the router's own `Allow` header is compared with the document);
- `integrations/spec/veyron-openapi.json` differs from the generated document;
- a real serialized handler value has a key the schema lacks, lacks a required key, or has a wrong scalar type.

Go tests hold the Terraform provider's fake API and its request bodies to the same file
(`internal/specgate`), so a shape the real handlers do not produce fails there too. The Python and Go SDK tests use
payloads copied from the real result types.

Fields the handlers leave free-form stay free-form: `GET /vms/:ns/:name` returns the full stored Machine object, and
the SDKs type nested objects (`expose`, `image`, `control`, ...) as plain maps.

Operations that answer a bare body instead of the `{status, success, data, ...}` envelope carry
`x-veyron-envelope: false`: network attachments (`/network/nads`) and `POST /snapshots`. Both clients accept either.

## Regenerate

```
veyron api-spec --format json --output integrations/spec/veyron-openapi.json --force
python3 integrations/sdk/generate.py
```

## Covered operations

Health; list, get, create, update (hot-plug cpus/memory), delete, start, stop, restart machine; list, create (two routes), delete, restore snapshot; list nodes; list, create, delete network attachment definitions.
Most of the API wraps answers in `{status, success, data, error, metadata}`; the clients unwrap `data` (or take a bare body)
and turn `error` into typed errors carrying the HTTP status, code, message and request id.

SDK return types follow the real schemas: `health_check()` returns `HealthData`, `restore_snapshot()` returns `RestoreResult`,
`create_vm()` returns `CreateVmResult`. Snapshot bodies use the handler's own property names (`snapshot_name`, `new_name`);
the server also accepts `name` as an alias.

## Behaviour shared by both SDKs

- Bearer token from an argument or `VEYRON_TOKEN`. It is never logged and never appears in `repr`/`String()` or an error.
- Base URL from an argument or `VEYRON_URL`; CA bundle from an argument or `VEYRON_CA_BUNDLE`. TLS verification cannot be disabled.
- Per-attempt timeout (30 s). Only GET is retried (connection errors, 429, 502, 503, 504; 2 extra tries, exponential backoff).
  Create, delete, start, stop and snapshot calls are never retried, because a retry after a lost reply could repeat the change.
- Typed errors: 401, 403, 404, 409, 400/422, 501, 5xx and transport failures are distinct.

## Regenerate and test

```
python3 integrations/sdk/generate.py            # rewrite the generated files
python3 integrations/sdk/generate.py --check    # CI: exit 1 if stale
python -m pytest integrations/sdk/python
(cd integrations/sdk/go && go vet ./... && go test ./...)
```

## Ansible collection

Common options: `url` (`VEYRON_URL`), `token` (`VEYRON_TOKEN`, `no_log`), `validate_certs`, `ca_path`
(`VEYRON_CA_BUNDLE`), `timeout`.

| Module | States | Notes |
|---|---|---|
| `veyron_machine` | `present`, `absent`, `started`, `stopped` | Idempotent. Creation options apply only when the machine does not exist; an existing machine is never reconfigured. |
| `veyron_machine_info` | none | Read-only list or lookup. |
| `veyron_snapshot` | `present`, `absent` | Idempotent only when `name` is set. Restore is deliberately not offered. |

**Check mode.** Veyron has no server-side dry run for create, delete, start, stop or snapshot routes. The modules do
the planning themselves: they GET the current state, report `changed` and the `actions` they would take, and send no
POST or DELETE. Unit tests assert that.

**Power state.** Judged from the free-text `status` of the machine list: `running`/`starting` count as started,
`stopped`/`stopping`/`off`/`halted` as stopped; anything else makes the module send the power request. This vocabulary
comes from reading the code, not from a live server.

**Licence note.** The modules carry the repository's licence, not the GPLv3 header `ansible-test sanity` expects;
`tests/sanity/ignore-*.txt` lists that one exception. Decide before any Galaxy upload.

Tests run with `ansible-test units` and `ansible-test sanity` from a copy of the collection at
`ansible_collections/zyvorai/veyron` (see `integrations/ansible/README.md`).
