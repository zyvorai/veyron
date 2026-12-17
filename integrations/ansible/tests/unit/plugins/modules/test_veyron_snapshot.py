# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

from ansible_collections.zyvorai.veyron.plugins.modules import veyron_snapshot as mod


def args(fake, **kw):
    base = dict(url=fake.url, token="t", namespace="nc-t")
    base.update(kw)
    return base


def test_create_idempotent_by_name(fake, run_module):
    r = run_module(mod, args(fake, machine="m1", name="s1"))
    assert r["changed"] and r["result"]["status"] == "Saving"
    assert fake.mutating()[0][3] == {"app_consistent": False, "name": "s1"}
    n = len(fake.mutating())
    assert not run_module(mod, args(fake, machine="m1", name="s1"))["changed"]
    assert len(fake.mutating()) == n


def test_unnamed_always_creates(fake, run_module):
    assert run_module(mod, args(fake, machine="m1"))["changed"]
    assert fake.mutating()[0][3] == {"app_consistent": False}


def test_absent(fake, run_module):
    fake.snapshots[("nc-t", "s1")] = "m1"
    assert run_module(mod, args(fake, name="s1", state="absent"))["changed"]
    assert fake.snapshots == {}
    assert not run_module(mod, args(fake, name="s1", state="absent"))["changed"]


def test_absent_machine_mismatch_is_untouched(fake, run_module):
    fake.snapshots[("nc-t", "s1")] = "m1"
    assert not run_module(mod, args(fake, name="s1", machine="other", state="absent"))["changed"]
    assert ("nc-t", "s1") in fake.snapshots


def test_check_mode(fake, run_module):
    r = run_module(mod, args(fake, machine="m1", name="s1"), check_mode=True)
    assert r["changed"] and r["actions"] == ["create"] and "result" not in r
    fake.snapshots[("nc-t", "s1")] = "m1"
    r = run_module(mod, args(fake, name="s1", state="absent"), check_mode=True)
    assert r["changed"] and fake.mutating() == [] and ("nc-t", "s1") in fake.snapshots


def test_required_args(fake, run_module):
    assert run_module(mod, args(fake))["failed"]  # present without machine
    assert run_module(mod, args(fake, state="absent"))["failed"]  # absent without name
