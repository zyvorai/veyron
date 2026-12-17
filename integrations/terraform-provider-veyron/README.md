# terraform-provider-veyron

Terraform provider for [Veyron](../../README.md), built with `terraform-plugin-framework`.

> **Tested against a fake API, not verified against a live Veyron.** All tests run a real `terraform`/`tofu` binary against an in-memory `httptest` fake of the API. No cluster, demo host or real token was used. Request/response shapes were read from the Rust handlers (`src/api/http_server/web/vm.rs`, `resources.rs`, `src/api/handlers/multus.rs`), because `src/api/openapi.rs` only documents a few VM, event and health routes.

| Kind | Name | API |
| --- | --- | --- |
| resource | `veyron_machine` | `POST/GET /vms`, `PUT /vms/:ns/:name` (cpu/memory hot-plug), `POST /vms/:ns/:name/{start,stop}`, `DELETE /vms/:ns/:name` |
| resource | `veyron_network_attachment` | `GET/POST /network/nads`, `DELETE /network/nads/:ns/:name` (Multus NAD) |
| data source | `veyron_machine`, `veyron_machines` | `GET /vms` |
| data source | `veyron_nodes` | `GET /nodes` |

Docs are in [`docs/`](docs/) (generated with `tfplugindocs` from the schema; examples in [`examples/`](examples/)).

## Behaviour worth knowing

- **Async honesty.** Create returns once the API accepts the request. With `wait_for_ready = true` (default) the provider polls until the machine is Running and ready; a timeout keeps the machine and warns, a Failed status errors.
- **Destructive deletes.** The API has no server-side dry run for deletes. `terraform plan` is the dry run, and `deletion_protection` (default `true`) is the explicit confirmation: destroy is refused until you set it to `false` and apply.
- **Reads use the list route.** `GET /vms/:ns/:name` returns the raw Machine object whose shape is not documented, so reads use the typed list rows.
- **Create-only attributes** (`template`, `profile`, `instance_type`, `disk_size`, `cloud_init`) cannot be read back; changing them replaces the machine, except after an import where they were never recorded.
- **Import:** `terraform import veyron_machine.web ns/name`.
- **Auth:** `VEYRON_TOKEN` (sensitive), `VEYRON_URL`, optional `VEYRON_CA_BUNDLE`; `insecure` is off by default.

## Develop

```sh
cd integrations/terraform-provider-veyron
go build ./...
go test ./...            # needs terraform or tofu on PATH for the provider tests (they skip otherwise)
go run github.com/hashicorp/terraform-plugin-docs/cmd/tfplugindocs@latest generate --provider-name veyron --rendered-provider-name Veyron
```

Local use before a registry release: build the binary and point a `dev_overrides` block in `~/.terraformrc` at it. This module is not published to any registry.
