# zyvorai.veyron Ansible collection

Modules for the Veyron REST API. Tested against a fake API (unit tests), not verified against a live Veyron.

| Module | What it does |
| --- | --- |
| `zyvorai.veyron.veyron_machine` | `present` / `absent` / `started` / `stopped` for one machine; idempotent; check mode |
| `zyvorai.veyron.veyron_machine_info` | list machines in a namespace or fetch one (read-only) |
| `zyvorai.veyron.veyron_snapshot` | create / delete a snapshot (idempotent when named); check mode |

Connection options on every module: `url` (`VEYRON_URL`), `token` (`VEYRON_TOKEN`, no_log), `validate_certs`,
`ca_path` (`VEYRON_CA_BUNDLE`), `timeout`.

```yaml
- hosts: localhost
  gather_facts: false
  tasks:
    - zyvorai.veyron.veyron_machine:
        url: https://veyron.example.com
        namespace: nc-demo
        name: web-1
        template: ubuntu-server
        state: started
```

Behaviour worth knowing:

- Veyron has no server-side dry run for create, delete, start, stop or snapshot routes. Check mode here reads the current
  state (GET only) and reports the change it would make; it never sends a mutating request.
- An existing machine is never reconfigured; creation options apply only when it does not exist.
- Power state is judged from Veyron's free-text `status` (`running`/`starting` = started; `stopped`/`stopping`/`off`/`halted` = stopped).
  Other values make the module send the power request. This vocabulary was taken from the code, not observed on a live server.
- `veyron_snapshot` restores nothing by design.

Development (from the repo root; the collection must sit at `ansible_collections/zyvorai/veyron`):

```
python -m venv .venv && .venv/bin/pip install ansible-core pytest
mkdir -p build/ansible_collections/zyvorai && ln -s "$PWD/integrations/ansible" build/ansible_collections/zyvorai/veyron
cd build/ansible_collections/zyvorai/veyron && ../../../../.venv/bin/ansible-test units --python 3.13 -v
```
