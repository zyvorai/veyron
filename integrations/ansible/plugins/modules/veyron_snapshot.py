#!/usr/bin/python
# -*- coding: utf-8 -*-
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

DOCUMENTATION = r"""
module: veyron_snapshot
short_description: Create and delete Veyron machine snapshots
version_added: "0.1.0"
description:
  - Reads C(GET /api/v1/snapshots).
  - Creates through C(POST /api/v1/snapshots/{ns}/{machine}/create).
  - Deletes through C(POST /api/v1/snapshots/{ns}/{name}/delete).
  - Idempotent only when O(name) is given. Without a name every V(present) run creates a new snapshot named by the server.
  - Check mode makes only read requests. Veyron has no server-side dry run for these routes, so check mode is computed here.
  - Restoring is not offered; restoring is a deliberate, separate action in the console or API.
extends_documentation_fragment:
  - zyvorai.veyron.veyron
options:
  name:
    description: Snapshot name. Required for V(absent).
    type: str
  machine:
    description: Machine to snapshot. Required for V(present); for V(absent) it narrows the match.
    type: str
  namespace:
    description: Namespace.
    type: str
    default: default
  state:
    description: V(present) creates the snapshot if no snapshot of that name exists, V(absent) deletes it if it does.
    type: str
    choices: [present, absent]
    default: present
  app_consistent:
    description: Ask for an application-consistent (quiesced) snapshot where the platform supports it.
    type: bool
    default: false
author:
  - Zyvor AI Labs (@zyvorai)
"""

EXAMPLES = r"""
- name: Snapshot before a change (idempotent because it is named)
  zyvorai.veyron.veyron_snapshot:
    url: https://veyron.example.com
    namespace: nc-demo
    machine: web-1
    name: pre-upgrade

- name: Remove it afterwards
  zyvorai.veyron.veyron_snapshot:
    url: https://veyron.example.com
    namespace: nc-demo
    name: pre-upgrade
    state: absent
"""

RETURN = r"""
actions:
  description: API calls made (in check mode, the calls that would be made).
  returned: always
  type: list
  elements: str
snapshot:
  description: The existing snapshot record before the change, or V(null).
  returned: always
  type: dict
result:
  description: Server answer to the create call (name, status, kind, consistency).
  returned: when a snapshot was created
  type: dict
"""

from ansible.module_utils.basic import AnsibleModule

from ansible_collections.zyvorai.veyron.plugins.module_utils.veyron_api import (
    VeyronAPIError,
    VeyronClient,
    common_argument_spec,
)


def main():
    spec = common_argument_spec()
    spec.update(
        name=dict(type="str"),
        machine=dict(type="str"),
        namespace=dict(type="str", default="default"),
        state=dict(type="str", default="present", choices=["present", "absent"]),
        app_consistent=dict(type="bool", default=False),
    )
    module = AnsibleModule(
        argument_spec=spec,
        supports_check_mode=True,
        required_if=[("state", "present", ["machine"]), ("state", "absent", ["name"])],
    )
    p = module.params
    client = VeyronClient(p)
    out = dict(changed=False, actions=[], snapshot=None)
    try:
        existing = None
        if p["name"]:
            for s in client.list_snapshots(p["namespace"]):
                if s.get("name") == p["name"] and (not p["machine"] or s.get("vm_name") == p["machine"]):
                    existing = s
                    break
        out["snapshot"] = existing
        if p["state"] == "present" and existing is None:
            out.update(changed=True, actions=["create"])
            if not module.check_mode:
                body = {"app_consistent": p["app_consistent"]}
                if p["name"]:
                    body["name"] = p["name"]
                out["result"] = client.create_snapshot(p["namespace"], p["machine"], body)
        elif p["state"] == "absent" and existing is not None:
            out.update(changed=True, actions=["delete"])
            if not module.check_mode:
                client.delete_snapshot(p["namespace"], p["name"])
    except VeyronAPIError as e:
        module.fail_json(msg=str(e), status=e.status, code=e.code)
    module.exit_json(**out)


if __name__ == "__main__":
    main()
