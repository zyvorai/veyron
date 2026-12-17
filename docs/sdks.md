<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# SDKs and Ansible collection

[Docs home](README.md) · [API](api.md) · [Integrations](integrations.md)

Python and Go clients and an Ansible collection for the Veyron REST API. They live in the repository
under `integrations/` and are not published anywhere (no PyPI, Go proxy tag or Galaxy upload).

**Tested against a fake API, not verified against a live Veyron.** Every test talks to a fake HTTP server written from
the handler code. Response shapes, status text and error codes have not been compared with a running server.

| Path | What |
|---|---|
| `integrations/spec/veyron-openapi.json` | Hand-written OpenAPI 3.0 snapshot of the routes the clients use |
| `integrations/sdk/generate.py` | Deterministic generator: spec to Python and Go models and operations (`--check` fails if they are stale) |
| `integrations/sdk/python/` | `veyron_sdk`, synchronous, standard library only, pytest |
| `integrations/sdk/go/` | package `veyron`, standard library only, `go test` with `httptest` |
| `integrations/ansible/` | collection `zyvorai.veyron`: `veyron_machine`, `veyron_machine_info`, `veyron_snapshot` |

## Why a hand-written spec

`GET /api/openapi.json` (`src/api/openapi.rs`) documents only a few routes (health, events, RDP) and none of
the machine lifecycle or snapshot routes. The snapshot in `integrations/spec` was written from the handlers in
`src/api/http_server/web/vm.rs` and `resources.rs`. When the server's own document grows to cover those routes,
point `generate.py` at it. Fields the handlers do not pin down (for example the detail returned by `GET /vms/:ns/:name`)
are free-form objects.

## Covered operations

Health; list, get, create, delete, start, stop, restart machine; list, create, delete, restore snapshot.
Everything the API returns is wrapped in `{status, success, data, error, metadata}`; the clients unwrap `data`
and turn `error` into typed errors carrying the HTTP status, code, message and request id.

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
