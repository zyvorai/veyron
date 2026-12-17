"""Tiny fake Veyron API for tests: scripted responses, records every request."""
import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer


class Fake:
    def __init__(self):
        self.requests = []
        self.routes = {}  # (method, path) -> list of (status, body) consumed in order; last one repeats
        self.srv = HTTPServer(("127.0.0.1", 0), self._handler())
        self.url = "http://127.0.0.1:%d" % self.srv.server_port
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)

    def on(self, method, path, *responses):
        self.routes[(method, path)] = list(responses)

    def start(self):
        self.thread.start()
        return self

    def stop(self):
        self.srv.shutdown()
        self.srv.server_close()

    def _handler(self):
        fake = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _do(self):
                n = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(n) if n else b""
                fake.requests.append({
                    "method": self.command, "path": self.path,
                    "auth": self.headers.get("Authorization"),
                    "body": json.loads(raw) if raw else None,
                })
                key = (self.command, self.path.split("?")[0])
                queue = fake.routes.get(key)
                if not queue:
                    status, body = 404, {"status": 404, "success": False, "error": {"code": "NOT_FOUND", "message": "no route"}, "metadata": {"request_id": "r-1"}}
                else:
                    status, body = queue[0] if len(queue) == 1 else queue.pop(0)
                out = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

            do_GET = do_POST = do_PUT = do_DELETE = _do

        return H


def ok(data):
    return 200, {"status": 200, "success": True, "data": data, "metadata": {"request_id": "r-0"}}


def err(status, code, message):
    return status, {"status": status, "success": False, "data": None, "error": {"code": code, "message": message}, "metadata": {"request_id": "r-9"}}
