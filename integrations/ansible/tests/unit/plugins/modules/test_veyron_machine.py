# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type

import pytest

from ansible_collections.zyvorai.veyron.plugins.modules import veyron_machine as mod

TOKEN = "s3cret-token"


def args(fake, **kw):
    base = dict(url=fake.url, token=TOKEN, namespace="nc-t", name="m1")
    base.update(kw)
    return base


def test_create_then_idempotent(fake, run_module):
    r = run_module(mod, args(fake, template="ubuntu", cpus=2))
    assert r["changed"] and r["actions"] == ["create"]
    post = fake.mutating()[0]
    assert post[3] == {"name": "m1", "namespace": "nc-t", "template": "ubuntu", "cpus": 2}
    assert post[4] == "Bearer " + TOKEN
    n = len(fake.mutating())
    r = run_module(mod, args(fake, template="ubuntu", cpus=2))
    assert not r["changed"] and len(fake.mutating()) == n


def test_present_start_false_creates_stopped(fake, run_module):
    run_module(mod, args(fake, start=False))
    assert fake.machines[("nc-t", "m1")] == "Stopped"


def test_started_and_stopped_transitions(fake, run_module):
    fake.machines[("nc-t", "m1")] = "Stopped"
    r = run_module(mod, args(fake, state="started"))
    assert r["changed"] and r["actions"] == ["start"] and fake.machines[("nc-t", "m1")] == "Running"
    assert not run_module(mod, args(fake, state="started"))["changed"]
    r = run_module(mod, args(fake, state="stopped"))
    assert r["changed"] and fake.machines[("nc-t", "m1")] == "Stopped"
    assert not run_module(mod, args(fake, state="stopped"))["changed"]


def test_started_creates_missing(fake, run_module):
    r = run_module(mod, args(fake, state="started"))
    assert r["actions"] == ["create"] and fake.machines[("nc-t", "m1")] == "Running"


def test_unknown_status_gets_power_request(fake, run_module):
    fake.machines[("nc-t", "m1")] = "Paused"
    assert run_module(mod, args(fake, state="started"))["actions"] == ["start"]


def test_stopped_missing_fails(fake, run_module):
    res = run_module(mod, args(fake, state="stopped"))
    assert res['failed']
    assert "does not exist" in res["msg"]


def test_absent(fake, run_module):
    fake.machines[("nc-t", "m1")] = "Running"
    assert run_module(mod, args(fake, state="absent"))["changed"]
    assert ("nc-t", "m1") not in fake.machines
    assert not run_module(mod, args(fake, state="absent"))["changed"]


@pytest.mark.parametrize("state,seed", [("present", None), ("absent", "Running"), ("started", "Stopped"), ("stopped", "Running")])
def test_check_mode_makes_no_changes(fake, run_module, state, seed):
    if seed:
        fake.machines[("nc-t", "m1")] = seed
    before = dict(fake.machines)
    r = run_module(mod, args(fake, state=state), check_mode=True)
    assert r["changed"] is True and r["actions"]
    assert fake.mutating() == [] and fake.machines == before


def test_check_mode_unchanged(fake, run_module):
    fake.machines[("nc-t", "m1")] = "Running"
    assert run_module(mod, args(fake, state="started"), check_mode=True)["changed"] is False


def test_api_error_fails_without_token(fake, run_module):
    fake.force[("GET", "/api/v1/vms")] = (403, {"code": "FORBIDDEN", "message": "role too low"})
    res = run_module(mod, args(fake))
    assert res['failed']
    assert res["status"] == 403 and res["code"] == "FORBIDDEN" and TOKEN not in str(res)


def test_transport_error_fails_cleanly(run_module):
    res = run_module(mod, dict(url="http://127.0.0.1:1", token=TOKEN, name="m1", timeout=2))
    assert res['failed']
    assert res["code"] == "TRANSPORT" and TOKEN not in str(res)


def test_token_from_env(fake, run_module, monkeypatch):
    monkeypatch.setenv("VEYRON_TOKEN", "envtok")
    monkeypatch.setenv("VEYRON_URL", fake.url)
    run_module(mod, dict(name="m1", namespace="nc-t"))
    assert fake.requests[0][4] == "Bearer envtok"
