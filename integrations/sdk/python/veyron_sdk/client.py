# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Synchronous Veyron client (standard library only)."""
import json
import os
import socket
import ssl
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, Optional

from ._operations import _Operations
from .errors import TransportError, VeyronError, error_for

_RETRY_STATUS = (429, 502, 503, 504)


class Client(_Operations):
    """Veyron API client.

    Token: the `token` argument, else the `VEYRON_TOKEN` environment variable. It is sent as
    `Authorization: Bearer` and is never logged, never part of `repr()` and never put in an
    exception message.

    Base URL: `base_url` or `VEYRON_URL`. CA bundle: `ca_bundle` or `VEYRON_CA_BUNDLE`
    (a PEM file); without one the system trust store is used. TLS verification cannot be
    switched off.

    Retries: only GET requests are retried (connection errors, 429, 502, 503, 504), up to
    `retries` extra attempts with exponential backoff. Mutating calls are never retried because
    a retry after a lost reply can repeat a change.
    """

    def __init__(
        self,
        base_url: Optional[str] = None,
        token: Optional[str] = None,
        *,
        timeout: float = 30.0,
        retries: int = 2,
        backoff: float = 0.5,
        ca_bundle: Optional[str] = None,
        user_agent: str = "veyron-sdk-python/0.1.0",
    ):
        self._base_url = (base_url or os.environ.get("VEYRON_URL") or "").rstrip("/")
        if not self._base_url:
            raise VeyronError("no base URL: pass base_url or set VEYRON_URL")
        if not self._base_url.startswith(("http://", "https://")):
            raise VeyronError("base URL must start with http:// or https://")
        self._token = token if token is not None else os.environ.get("VEYRON_TOKEN")
        self._timeout = timeout
        self._retries = max(0, retries)
        self._backoff = backoff
        self._user_agent = user_agent
        bundle = ca_bundle or os.environ.get("VEYRON_CA_BUNDLE")
        self._ssl = ssl.create_default_context(cafile=bundle) if bundle else ssl.create_default_context()
        self._sleep = time.sleep

    def __repr__(self) -> str:
        return "Client(base_url=%r, token=%s)" % (self._base_url, "<set>" if self._token else "<none>")

    def _call(self, method: str, path: str, query: Optional[Dict[str, str]] = None, body: Any = None) -> Any:
        url = self._base_url + path
        if query:
            url += "?" + urllib.parse.urlencode(query)
        headers = {"Accept": "application/json", "User-Agent": self._user_agent}
        if self._token:
            headers["Authorization"] = "Bearer " + self._token
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        elif method == "POST":
            headers["Content-Type"] = "application/json"
            data = b"{}"
        attempts = 1 + (self._retries if method == "GET" else 0)
        last: Optional[Exception] = None
        for attempt in range(attempts):
            if attempt:
                self._sleep(self._backoff * (2 ** (attempt - 1)))
            req = urllib.request.Request(url, data=data, method=method, headers=headers)
            try:
                with urllib.request.urlopen(req, timeout=self._timeout, context=self._ssl) as resp:
                    return self._unwrap(resp.status, resp.read())
            except urllib.error.HTTPError as e:
                payload = e.read()
                if e.code in _RETRY_STATUS and attempt + 1 < attempts:
                    last = e
                    continue
                self._unwrap(e.code, payload)  # raises
                raise  # pragma: no cover
            except (urllib.error.URLError, socket.timeout, ConnectionError, ssl.SSLError, TimeoutError) as e:
                last = e
                if attempt + 1 < attempts:
                    continue
                raise TransportError("%s %s failed: %s" % (method, path, getattr(e, "reason", e))) from None
        raise TransportError("%s %s failed" % (method, path)) from last  # pragma: no cover

    @staticmethod
    def _unwrap(status: int, raw: bytes) -> Any:
        try:
            doc = json.loads(raw.decode() or "null")
        except ValueError:
            doc = None
        if 200 <= status < 300:
            if isinstance(doc, dict) and "data" in doc and "success" in doc:
                return doc["data"]
            return doc
        code, message, rid = "HTTP_%d" % status, "request failed", None
        if isinstance(doc, dict):
            err = doc.get("error")
            if isinstance(err, dict):
                code = str(err.get("code", code))
                message = str(err.get("message", message))
            elif isinstance(err, str):  # auth routes: {"error": CODE, "message": ...}
                code = err
                message = str(doc.get("message", message))
            elif "message" in doc:
                message = str(doc["message"])
            meta = doc.get("metadata")
            if isinstance(meta, dict):
                rid = meta.get("request_id")
        raise error_for(status, code, message, rid)
