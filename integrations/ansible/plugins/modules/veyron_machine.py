#!/usr/bin/python
# -*- coding: utf-8 -*-
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

DOCUMENTATION = r"""
module: veyron_machine
short_description: Create, delete, start and stop Veyron machines
version_added: "0.1.0"
description:
  - Idempotent lifecycle of one machine, read through C(GET /api/v1/vms) and changed through the create, delete, start and stop routes.
  - Check mode makes only read requests and reports what would change. Veyron has no server-side dry run for these routes, so check mode is computed here.
  - An existing machine is never modified except for its power state. The creation options are used only when the machine does not exist.
  - Power state is judged from the free-text status Veyron reports.
  - V(running) and V(starting) count as started; V(stopped), V(stopping), V(off) and V(halted) count as stopped.
  - Any other status is treated as neither, so the module sends the power request.
extends_documentation_fragment:
  - zyvorai.veyron.veyron
options:
  name:
    description: Machine name.
    type: str
    required: true
  namespace:
    description: Namespace of the machine.
    type: str
    default: default
  state:
    description:
      - V(present) creates the machine if missing (running unless O(start=false)).
      - V(absent) deletes it if it exists.
      - V(started) creates it if missing, then makes sure it is running.
      - V(stopped) makes sure an existing machine is stopped. A missing machine is not created; the module fails.
    type: str
    choices: [present, absent, started, stopped]
    default: present
  template:
    description: Template to create from (creation only).
    type: str
  profile:
    description: Resource profile (creation only).
    type: str
  cpus:
    description: Number of vCPUs (creation only).
    type: int
  memory:
    description: Memory size such as V(8Gi) (creation only).
    type: str
  disk_size:
    description: Root disk size such as V(40Gi) (creation only).
    type: str
  cloud_init:
    description: Cloud-init user data (creation only).
    type: str
  start:
    description: With O(state=present), set to V(false) to create the machine stopped.
    type: bool
    default: true
author:
  - Zyvor AI Labs (@zyvorai)
"""

EXAMPLES = r"""
- name: Create a machine from a template
  zyvorai.veyron.veyron_machine:
    url: https://veyron.example.com
    namespace: nc-demo
    name: web-1
    template: ubuntu-server
    cpus: 2
    memory: 4Gi

- name: Make sure it is running
  zyvorai.veyron.veyron_machine:
    url: https://veyron.example.com
    namespace: nc-demo
    name: web-1
    state: started

- name: What would stopping it do?
  zyvorai.veyron.veyron_machine:
    url: https://veyron.example.com
    namespace: nc-demo
    name: web-1
    state: stopped
  check_mode: true

- name: Delete it
  zyvorai.veyron.veyron_machine:
    url: https://veyron.example.com
    namespace: nc-demo
    name: web-1
    state: absent
"""

RETURN = r"""
actions:
  description: API calls made (in check mode, the calls that would be made).
  returned: always
  type: list
  elements: str
  sample: ["create", "start"]
machine:
  description: The machine as last read before the change, or V(null) if it did not exist. Not refreshed after a change.
  returned: always
  type: dict
"""

from ansible.module_utils.basic import AnsibleModule

from ansible_collections.zyvorai.veyron.plugins.module_utils.veyron_api import (
    VeyronAPIError,
    VeyronClient,
    common_argument_spec,
    power_state,
)

CREATE_KEYS = ("template", "profile", "cpus", "memory", "disk_size", "cloud_init")


def plan(state, vm):
    """Return the ordered list of actions needed to reach `state`; raises ValueError if impossible."""
    if state == "absent":
        return ["delete"] if vm else []
    if state == "present":
        return [] if vm else ["create"]
    if state == "started":
        if not vm:
            return ["create"]
        return [] if power_state(vm) == "running" else ["start"]
    if state == "stopped":
        if not vm:
            raise ValueError("machine does not exist, so it cannot be stopped")
        return [] if power_state(vm) == "stopped" else ["stop"]
    raise ValueError("unknown state")


def main():
    spec = common_argument_spec()
    spec.update(
        name=dict(type="str", required=True),
        namespace=dict(type="str", default="default"),
        state=dict(type="str", default="present", choices=["present", "absent", "started", "stopped"]),
        template=dict(type="str"),
        profile=dict(type="str"),
        cpus=dict(type="int"),
        memory=dict(type="str"),
        disk_size=dict(type="str"),
        cloud_init=dict(type="str"),
        start=dict(type="bool", default=True),
    )
    module = AnsibleModule(argument_spec=spec, supports_check_mode=True)
    p = module.params
    client = VeyronClient(p)
    try:
        vm = client.find_machine(p["namespace"], p["name"])
        try:
            actions = plan(p["state"], vm)
        except ValueError as e:
            module.fail_json(msg=str(e), actions=[], machine=vm)
        result = dict(changed=bool(actions), actions=actions, machine=vm)
        if actions and not module.check_mode:
            for action in actions:
                if action == "create":
                    body = {"name": p["name"], "namespace": p["namespace"]}
                    body.update((k, p[k]) for k in CREATE_KEYS if p[k] is not None)
                    if p["state"] == "present" and not p["start"]:
                        body["start"] = False
                    client.create_machine(body)
                elif action == "delete":
                    client.delete_machine(p["namespace"], p["name"])
                else:
                    client.power(p["namespace"], p["name"], action)
    except VeyronAPIError as e:
        module.fail_json(msg=str(e), status=e.status, code=e.code)
    module.exit_json(**result)


if __name__ == "__main__":
    main()
