# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Fixtures: a fake Veyron API on localhost and a runner for modules."""
from __future__ import absolute_import, division, print_function

__metaclass__ = type

import contextlib
import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest
from ansible.module_utils import basic


class Exit(Exception):
    def __init__(self, result):
        super(Exit, self).__init__("exit")
        self.result = result


class Fail(Exit):
    pass


class FakeVeyron(object):
    """Stateful fake: machines and snapshots in memory; records every request."""

    def __init__(self):
        self.machines = {}  # (ns, name) -> status
        self.snapshots = {}  # (ns, name) -> vm
        self.requests = []
        self.force = {}  # (method, path) -> (status, body)
        fake = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _send(self, status, data=None, err=None):
                doc = {"status": status, "success": err is None, "data": data, "metadata": {"request_id": "r-1"}}
                if err:
                    doc["error"] = {"code": err[0], "message": err[1]}
                out = json.dumps(doc).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

            def _do(self):
                n = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(n)) if n else None
                path, _sep, query = self.path.partition("?")
                fake.requests.append((self.command, path, query, body, self.headers.get("Authorization")))
                if (self.command, path) in fake.force:
                    st, doc = fake.force[(self.command, path)]
                    return self._send(st, err=(doc["code"], doc["message"]))
                parts = path.strip("/").split("/")  # api v1 ...
                ns = query.split("=", 1)[1] if query.startswith("namespace=") else "default"
                if path == "/api/v1/vms" and self.command == "GET":
                    return self._send(200, [{"name": n_, "namespace": ns, "status": s} for (k_ns, n_), s in sorted(fake.machines.items()) if k_ns == ns])
                if path == "/api/v1/vms" and self.command == "POST":
                    fake.machines[(body.get("namespace", "default"), body["name"])] = "Running" if body.get("start", True) else "Stopped"
                    return self._send(200, {"message": "created"})
                if parts[2] == "vms" and len(parts) == 5 and self.command == "DELETE":
                    fake.machines.pop((parts[3], parts[4]), None)
                    return self._send(200, {"message": "deleted"})
                if parts[2] == "vms" and len(parts) == 6 and self.command == "POST":
                    fake.machines[(parts[3], parts[4])] = {"start": "Running", "stop": "Stopped", "restart": "Running"}[parts[5]]
                    return self._send(200, {"message": parts[5]})
                if path == "/api/v1/snapshots" and self.command == "GET":
                    return self._send(200, [{"name": n_, "vm_name": vm, "namespace": ns} for (k_ns, n_), vm in sorted(fake.snapshots.items()) if k_ns == ns])
                if parts[2] == "snapshots" and parts[-1] == "create":
                    fake.snapshots[(parts[3], body.get("name", "auto-1"))] = parts[4]
                    return self._send(200, {"name": body.get("name", "auto-1"), "status": "Saving"})
                if parts[2] == "snapshots" and parts[-1] == "delete":
                    fake.snapshots.pop((parts[3], parts[4]), None)
                    return self._send(200, {"message": "deleted"})
                return self._send(404, err=("NOT_FOUND", "no route"))

            do_GET = do_POST = do_DELETE = _do

        self.srv = HTTPServer(("127.0.0.1", 0), H)
        self.url = "http://127.0.0.1:%d" % self.srv.server_port
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def mutating(self):
        return [r for r in self.requests if r[0] != "GET"]

    def close(self):
        self.srv.shutdown()
        self.srv.server_close()


@pytest.fixture
def fake():
    f = FakeVeyron()
    yield f
    f.close()


def _args_ctx(args, check_mode):
    args = dict(args)
    if check_mode:
        args["_ansible_check_mode"] = True
    try:
        from ansible.module_utils.testing import patch_module_args
        return patch_module_args(args)
    except ImportError:
        @contextlib.contextmanager
        def legacy():
            old = getattr(basic, "_ANSIBLE_ARGS", None)
            basic._ANSIBLE_ARGS = json.dumps({"ANSIBLE_MODULE_ARGS": args}).encode()
            try:
                yield
            finally:
                basic._ANSIBLE_ARGS = old
        return legacy()


@pytest.fixture
def run_module(monkeypatch):
    def exit_json(self, **kw):
        kw.setdefault("changed", False)
        raise Exit(kw)

    def fail_json(self, msg, **kw):
        kw["failed"] = True
        kw["msg"] = msg
        raise Fail(kw)

    monkeypatch.setattr(basic.AnsibleModule, "exit_json", exit_json)
    monkeypatch.setattr(basic.AnsibleModule, "fail_json", fail_json)

    def run(module, args, check_mode=False):
        with _args_ctx(args, check_mode):
            try:
                module.main()
            except Exit as e:  # Fail is an Exit; its result carries failed=True
                return e.result
        raise AssertionError("module did not exit")

    return run


@pytest.fixture(autouse=True)
def no_system_proxies(monkeypatch):
    # On macOS, urllib asks the system configuration framework for proxies, which aborts in a
    # forked pytest-xdist worker. The fake API is on localhost, so no proxy is wanted anyway.
    import urllib.request

    monkeypatch.setattr(urllib.request, "getproxies", lambda: {})
