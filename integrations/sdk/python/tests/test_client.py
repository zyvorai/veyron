import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(__file__))
from fakeserver import Fake, err, ok  # noqa: E402

import veyron_sdk as v  # noqa: E402


@pytest.fixture
def fake():
    f = Fake().start()
    yield f
    f.stop()


def client(fake, **kw):
    kw.setdefault("token", "s3cret-token")
    kw.setdefault("backoff", 0)
    return v.Client(fake.url, **kw)


def test_list_vms_typed_and_bearer(fake):
    fake.on("GET", "/api/v1/vms", ok([{"name": "a", "namespace": "nc-1", "status": "Running", "ready": True, "zzz": 1}]))
    vms = client(fake).list_vms(namespace="nc-1")
    assert vms[0].name == "a" and vms[0].ready is True and vms[0].extra == {"zzz": 1}
    assert fake.requests[0]["auth"] == "Bearer s3cret-token"
    assert fake.requests[0]["path"] == "/api/v1/vms?namespace=nc-1"


def test_token_from_env(fake, monkeypatch):
    monkeypatch.setenv("VEYRON_TOKEN", "envtok")
    monkeypatch.setenv("VEYRON_URL", fake.url)
    # The real data of GET /health (HealthData in the generated spec), not a made-up {"ok": true}.
    fake.on("GET", "/api/v1/health", ok({"status": "healthy", "version": "v1", "service": "veyron-api", "cluster_context": "c"}))
    assert v.Client().health_check().status == "healthy"
    assert fake.requests[0]["auth"] == "Bearer envtok"


def test_token_never_in_repr_or_error(fake):
    fake.on("GET", "/api/v1/vms/n/x", err(401, "UNAUTHORIZED", "bad token"))
    c = client(fake)
    assert "s3cret-token" not in repr(c)
    with pytest.raises(v.AuthenticationError) as ei:
        c.get_vm("n", "x")
    assert "s3cret-token" not in str(ei.value) and "s3cret-token" not in repr(ei.value)


@pytest.mark.parametrize("status,cls", [
    (401, v.AuthenticationError), (403, v.PermissionDeniedError), (404, v.NotFoundError),
    (409, v.ConflictError), (400, v.ValidationError), (422, v.ValidationError),
    (501, v.NotImplementedByServer), (500, v.ServerError), (418, v.APIError),
])
def test_typed_errors(fake, status, cls):
    fake.on("DELETE", "/api/v1/vms/n/x", err(status, "CODE_X", "boom"))
    with pytest.raises(cls) as ei:
        client(fake).delete_vm("n", "x")
    e = ei.value
    assert (e.status, e.code, e.message, e.request_id) == (status, "CODE_X", "boom", "r-9")
    assert len(fake.requests) == 1  # DELETE is never retried


def test_get_retries_then_succeeds(fake):
    fake.on("GET", "/api/v1/vms", err(503, "UNAVAILABLE", "later"), err(503, "UNAVAILABLE", "later"), ok([]))
    assert client(fake, retries=2).list_vms() == []
    assert len(fake.requests) == 3


def test_get_retry_exhausted(fake):
    fake.on("GET", "/api/v1/vms", err(503, "UNAVAILABLE", "later"))
    with pytest.raises(v.ServerError):
        client(fake, retries=1).list_vms()
    assert len(fake.requests) == 2


def test_post_never_retried(fake):
    fake.on("POST", "/api/v1/vms/n/x/start", err(503, "UNAVAILABLE", "later"))
    with pytest.raises(v.ServerError):
        client(fake, retries=3).start_vm("n", "x")
    assert len(fake.requests) == 1


def test_transport_error_on_refused():
    c = v.Client("http://127.0.0.1:1", token="t", retries=1, backoff=0, timeout=2)
    with pytest.raises(v.TransportError):
        c.list_vms()


def test_timeout(fake):
    import socket
    import threading
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    s.listen(1)  # accepts at the TCP level, never answers
    c = v.Client("http://127.0.0.1:%d" % s.getsockname()[1], token="t", retries=0, timeout=0.3)
    with pytest.raises(v.TransportError):
        c.list_vms()
    s.close()


def test_create_vm_body_model_and_dict(fake):
    fake.on("POST", "/api/v1/vms", ok({"message": "created"}))
    c = client(fake)
    r = c.create_vm(v.CreateVmRequest(name="web", namespace="nc-1", cpus=2, start=False))
    assert r.message == "created"
    assert fake.requests[0]["body"] == {"name": "web", "namespace": "nc-1", "cpus": 2, "start": False}
    c.create_vm({"name": "x"})
    assert fake.requests[1]["body"] == {"name": "x"}


def test_path_segments_are_escaped(fake):
    fake.on("POST", "/api/v1/vms/n%2Fx/a%20b/stop", ok({"message": "stopped"}))
    assert client(fake).stop_vm("n/x", "a b").message == "stopped"


def test_snapshots(fake):
    fake.on("GET", "/api/v1/snapshots/n/vm1", ok([{"name": "s1", "vm_name": "vm1", "ready": True, "type": "Disk (CSI)"}]))
    fake.on("POST", "/api/v1/snapshots/n/vm1/create", ok({"name": "s2", "status": "Saving"}))
    fake.on("POST", "/api/v1/snapshots/n/s1/restore", ok({"name": "s1", "vm_name": "vm1", "kind": "disk", "in_place": False, "restored_vm": "vm1-restored", "claims": {"root": "vm1-restored-root"}, "message": "restoring"}))
    fake.on("POST", "/api/v1/snapshots/n/s1/delete", ok({"message": "deleted"}))
    c = client(fake)
    assert c.list_vm_snapshots("n", "vm1")[0].type == "Disk (CSI)"
    assert c.create_snapshot("n", "vm1", {"name": "s2"}).status == "Saving"
    restored = c.restore_snapshot("n", "s1")
    assert restored.restored_vm == "vm1-restored" and restored.in_place is False and restored.message == "restoring"
    assert c.delete_snapshot("n", "s1").message == "deleted"
    assert fake.requests[2]["body"] == {}  # POST without a body sends {}


def test_ca_bundle_missing_file_is_an_error(fake, tmp_path):
    with pytest.raises(Exception):
        v.Client(fake.url, ca_bundle=str(tmp_path / "nope.pem"))


def test_requires_base_url(monkeypatch):
    monkeypatch.delenv("VEYRON_URL", raising=False)
    with pytest.raises(v.VeyronError):
        v.Client()


def test_generated_files_are_current():
    import subprocess
    gen = os.path.join(os.path.dirname(__file__), "..", "..", "generate.py")
    assert subprocess.run([sys.executable, gen, "--check"]).returncode == 0
