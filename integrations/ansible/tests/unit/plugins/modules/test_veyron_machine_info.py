# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

from ansible_collections.zyvorai.veyron.plugins.modules import veyron_machine_info as mod


def test_lists_and_filters(fake, run_module):
    fake.machines[("nc-t", "a")] = "Running"
    fake.machines[("nc-t", "b")] = "Stopped"
    r = run_module(mod, dict(url=fake.url, namespace="nc-t"))
    assert [m["name"] for m in r["machines"]] == ["a", "b"] and r["changed"] is False
    r = run_module(mod, dict(url=fake.url, namespace="nc-t", name="b"), check_mode=True)
    assert [m["name"] for m in r["machines"]] == ["b"]
    assert run_module(mod, dict(url=fake.url, namespace="nc-t", name="zz"))["machines"] == []
    assert fake.mutating() == []
