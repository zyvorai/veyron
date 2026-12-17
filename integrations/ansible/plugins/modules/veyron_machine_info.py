#!/usr/bin/python
# -*- coding: utf-8 -*-
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

DOCUMENTATION = r"""
module: veyron_machine_info
short_description: List Veyron machines
version_added: "0.1.0"
description:
  - Read-only. Lists the machines of a namespace, or one machine by name.
  - Supports check mode (it never changes anything).
extends_documentation_fragment:
  - zyvorai.veyron.veyron
options:
  namespace:
    description: Namespace to list.
    type: str
    default: default
  name:
    description: Return only this machine.
    type: str
author:
  - Zyvor AI Labs (@zyvorai)
"""

EXAMPLES = r"""
- name: All machines in a namespace
  zyvorai.veyron.veyron_machine_info:
    url: https://veyron.example.com
    namespace: nc-demo
  register: out

- name: One machine
  zyvorai.veyron.veyron_machine_info:
    url: https://veyron.example.com
    namespace: nc-demo
    name: web-1
"""

RETURN = r"""
machines:
  description: Machines found (empty when O(name) matches nothing).
  returned: always
  type: list
  elements: dict
  contains:
    name:
      description: Machine name.
      type: str
    namespace:
      description: Namespace.
      type: str
    status:
      description: Status text reported by Veyron, for example V(Running).
      type: str
"""

from ansible.module_utils.basic import AnsibleModule

from ansible_collections.zyvorai.veyron.plugins.module_utils.veyron_api import (
    VeyronAPIError,
    VeyronClient,
    common_argument_spec,
)


def main():
    spec = common_argument_spec()
    spec.update(namespace=dict(type="str", default="default"), name=dict(type="str"))
    module = AnsibleModule(argument_spec=spec, supports_check_mode=True)
    try:
        machines = VeyronClient(module.params).list_machines(module.params["namespace"])
    except VeyronAPIError as e:
        module.fail_json(msg=str(e), status=e.status, code=e.code)
    if module.params["name"]:
        machines = [m for m in machines if m.get("name") == module.params["name"]]
    module.exit_json(changed=False, machines=machines)


if __name__ == "__main__":
    main()
