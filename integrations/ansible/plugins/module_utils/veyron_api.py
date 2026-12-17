# -*- coding: utf-8 -*-
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Shared client and argument spec for the zyvorai.veyron modules."""
from __future__ import absolute_import, division, print_function

__metaclass__ = type

import json

from ansible.module_utils.basic import env_fallback
from ansible.module_utils.common.text.converters import to_text
from ansible.module_utils.six.moves.urllib.error import HTTPError, URLError
from ansible.module_utils.six.moves.urllib.parse import quote, urlencode
from ansible.module_utils.urls import open_url


class VeyronAPIError(Exception):
    def __init__(self, status, code, message):
        super(VeyronAPIError, self).__init__("%s (HTTP %s, %s)" % (message, status, code))
        self.status = status
        self.code = code
        self.message = message


def common_argument_spec():
    return dict(
        url=dict(type="str", required=True, fallback=(env_fallback, ["VEYRON_URL"])),
        token=dict(type="str", no_log=True, fallback=(env_fallback, ["VEYRON_TOKEN"])),
        validate_certs=dict(type="bool", default=True),
        ca_path=dict(type="path", fallback=(env_fallback, ["VEYRON_CA_BUNDLE"])),
        timeout=dict(type="int", default=30),
    )


def _q(segment):
    return quote(segment, safe="")


class VeyronClient(object):
    def __init__(self, params):
        self.base = params["url"].rstrip("/")
        self._token = params.get("token")
        self.validate_certs = params["validate_certs"]
        self.ca_path = params.get("ca_path")
        self.timeout = params["timeout"]

    def _call(self, method, path, query=None, body=None):
        url = self.base + path
        if query:
            url += "?" + urlencode(query)
        headers = {"Accept": "application/json"}
        if self._token:
            headers["Authorization"] = "Bearer " + self._token
        data = None
        if method == "POST":
            data = json.dumps(body if body is not None else {})
            headers["Content-Type"] = "application/json"
        try:
            resp = open_url(
                url, method=method, data=data, headers=headers, timeout=self.timeout,
                validate_certs=self.validate_certs, ca_path=self.ca_path,
            )
            raw, status = resp.read(), resp.getcode()
        except HTTPError as e:
            raw, status = e.read(), e.code
        except (URLError, OSError) as e:
            # URLError text can echo the URL but never headers, so the token cannot leak here.
            raise VeyronAPIError(0, "TRANSPORT", "%s %s failed: %s" % (method, path, getattr(e, "reason", e)))
        try:
            doc = json.loads(to_text(raw) or "null")
        except ValueError:
            doc = None
        if 200 <= status < 300:
            if isinstance(doc, dict) and "success" in doc and "data" in doc:
                return doc["data"]
            return doc
        code, message = "HTTP_%s" % status, "request failed"
        if isinstance(doc, dict):
            err = doc.get("error")
            if isinstance(err, dict):
                code, message = str(err.get("code", code)), str(err.get("message", message))
            elif isinstance(err, str):
                code, message = err, str(doc.get("message", message))
            elif "message" in doc:
                message = str(doc["message"])
        raise VeyronAPIError(status, code, message)

    # -- machines
    def list_machines(self, namespace):
        return self._call("GET", "/api/v1/vms", {"namespace": namespace}) or []

    def find_machine(self, namespace, name):
        for vm in self.list_machines(namespace):
            if vm.get("name") == name:
                return vm
        return None

    def create_machine(self, body):
        return self._call("POST", "/api/v1/vms", body=body)

    def delete_machine(self, namespace, name):
        return self._call("DELETE", "/api/v1/vms/%s/%s" % (_q(namespace), _q(name)))

    def power(self, namespace, name, action):
        return self._call("POST", "/api/v1/vms/%s/%s/%s" % (_q(namespace), _q(name), action))

    # -- snapshots
    def list_snapshots(self, namespace):
        return self._call("GET", "/api/v1/snapshots", {"namespace": namespace}) or []

    def create_snapshot(self, namespace, machine, body):
        return self._call("POST", "/api/v1/snapshots/%s/%s/create" % (_q(namespace), _q(machine)), body=body)

    def delete_snapshot(self, namespace, name):
        return self._call("POST", "/api/v1/snapshots/%s/%s/delete" % (_q(namespace), _q(name)))


RUNNING = ("running", "starting")
STOPPED = ("stopped", "stopping", "off", "halted")


def power_state(vm):
    """Map the server's free-text status to running / stopped / other."""
    s = str(vm.get("status", "")).lower()
    if s in RUNNING:
        return "running"
    if s in STOPPED:
        return "stopped"
    return "other"
