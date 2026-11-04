#!/usr/bin/env python3.15
"""Exercise the real tunnel binaries over loopback; no VM or Python packages needed."""

from contextlib import ExitStack
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]
SERVER_ADDRESS = ("127.0.0.1", 2999)
SERVER_URL = "ws://127.0.0.1:2999/"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def check_port():
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind(SERVER_ADDRESS)
        except OSError as error:
            raise RuntimeError(
                "Cannot use 127.0.0.1:2999. Stop any existing local tunnel server "
                "before running the smoke test. No existing process was stopped."
            ) from error


def build_binaries():
    result = subprocess.run(
        ["cargo", "build", "--locked", "--workspace", "--bins", "--message-format=json"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
        check=False,
    )
    # Cargo reports executable paths, including custom target directories.
    binaries = {}
    for line in result.stdout.splitlines():
        event = json.loads(line)
        if event.get("reason") == "compiler-artifact" and event.get("executable"):
            binaries[event["target"]["name"]] = event["executable"]
        elif event.get("reason") == "compiler-message":
            print(event["message"].get("rendered", ""), file=sys.stderr, end="")
    result.check_returncode()
    require(
        {"tunnel-server", "tunnel-client"} <= binaries.keys(),
        "Cargo did not report both tunnel binaries",
    )
    return binaries


def stop_process(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def request(subdomain, path="/ready", method="GET", body=None, headers=None):
    connection = HTTPConnection(*SERVER_ADDRESS, timeout=2)
    try:
        connection.request(
            method,
            path,
            body=body,
            headers={"Host": f"{subdomain}.tunnel.winthermoen.no", **(headers or {})},
        )
        response = connection.getresponse()
        return (
            response.status,
            {key.lower(): value for key, value in response.getheaders()},
            response.read(),
        )
    finally:
        connection.close()


def wait_for(description, predicate, processes):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        for name, process in processes.items():
            require(process.poll() is None, f"{name} exited before {description}")
        if predicate():
            return
        time.sleep(0.05)
    raise RuntimeError(f"Timed out waiting for {description}")


def server_listening():
    try:
        with socket.create_connection(SERVER_ADDRESS, timeout=0.2):
            return True
    except OSError:
        return False


class EchoHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.reply(200, b"local endpoint ready")

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        self.reply(201, body)

    def do_HEAD(self):
        self.reply(200, b"local endpoint ready")

    def do_OPTIONS(self):
        self.reply(204, b"")

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("X-Smoke-Method", self.command)
        self.send_header("X-Smoke-Path", self.path)
        self.send_header("X-Smoke-Request", self.headers.get("X-Smoke-Request", ""))
        self.send_header("X-Smoke-Response", "from-local-endpoint")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def main():
    check_port()
    binaries = build_binaries()
    check_port()
    subdomain = f"smoke-{uuid.uuid4().hex[:12]}"

    with tempfile.TemporaryDirectory(prefix="tunnel-smoke-") as directory:
        log_dir = Path(directory)
        with ExitStack() as cleanup:
            def start(name, arguments):
                with (log_dir / f"{name}.log").open("wb") as log:
                    process = subprocess.Popen(
                        arguments,
                        cwd=ROOT,
                        stdin=subprocess.DEVNULL,
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        env={**os.environ, "RUST_LOG": "info"},
                    )
                cleanup.callback(stop_process, process)
                return process

            try:
                upstream = ThreadingHTTPServer(("127.0.0.1", 0), EchoHandler)
                cleanup.callback(upstream.server_close)
                threading.Thread(target=upstream.serve_forever, daemon=True).start()
                cleanup.callback(upstream.shutdown)

                server = start("server", [binaries["tunnel-server"]])
                wait_for("server startup", server_listening, {"server": server})
                require(request(subdomain)[0] == 404, "Missing tunnel should return 404")
                require(request(subdomain, "/")[0] == 404, "Missing root tunnel should return 404")

                unsupported_targets = (
                    ("GET", f"@127.0.0.1:{upstream.server_port}"),
                    ("CONNECT", f"127.0.0.1:{upstream.server_port}"),
                    ("GET", f"http://127.0.0.1:{upstream.server_port}/private"),
                    ("OPTIONS", "*"),
                )
                # With no registered client, 400 proves server-side rejection.
                for method, target in unsupported_targets:
                    require(request(subdomain, target, method)[0] == 400,
                            f"Server should reject {method} {target} before looking up a tunnel")

                client_args = [
                    binaries["tunnel-client"], str(upstream.server_port), subdomain,
                    "--server", SERVER_URL,
                ]
                client = start("client", client_args)
                wait_for(
                    "client registration",
                    lambda: request(subdomain)[0] == 200,
                    {"server": server, "client": client},
                )
                status, headers, body = request(subdomain)
                require(status == 200 and body == b"local endpoint ready", "GET failed")
                require(headers.get("x-smoke-method") == "GET", "GET method changed")

                for method, target in unsupported_targets:
                    status, headers, _ = request(subdomain, target, method)
                    require(status == 400, f"Unsupported target should return 400: {method} {target}")
                    require("x-smoke-path" not in headers, "Unsupported target reached the local endpoint")

                for path in (
                    "/", "/?signature=a%2Bb&retry=1", "/hooks/user@example.com//event",
                    "/@127.0.0.1:1/private", "/hooks//event?next=http://127.0.0.1:1/@user",
                ):
                    status, headers, body = request(subdomain, path)
                    require(status == 200 and body == b"local endpoint ready", f"GET {path} failed")
                    require(headers.get("x-smoke-path") == path, "Path/query changed")

                # Some proxies set Connection: upgrade even for ordinary HTTP.
                status, _, body = request(subdomain, "/", headers={"Connection": "upgrade"})
                require(status == 200 and body == b"local endpoint ready", "Plain root GET treated as WebSocket")

                for method, expected_status in (("HEAD", 200), ("OPTIONS", 204)):
                    status, headers, body = request(subdomain, "/", method)
                    require(status == expected_status and body == b"", f"Root {method} failed")
                    require(headers.get("x-smoke-method") == method, f"Root {method} method changed")
                    require(headers.get("x-smoke-path") == "/", f"Root {method} path changed")

                # A WebSocket attempt without a key must still be rejected by the server.
                status, headers, _ = request(subdomain, "/", headers={
                    "Connection": "Upgrade", "Upgrade": "WebSocket", "Sec-WebSocket-Version": "13",
                })
                require(status == 400, "Malformed WebSocket handshake should return 400")
                require("x-smoke-path" not in headers, "Malformed handshake reached the local endpoint")

                payload = b"\x00binary webhook\xff\r\n" + bytes(range(256))
                for path in ("/", "/?signature=a%2Bb&retry=1", "/webhook?signature=a%2Bb&retry=1"):
                    status, headers, body = request(
                        subdomain, path, "POST", payload,
                        {"Content-Type": "application/octet-stream", "X-Smoke-Request": subdomain},
                    )
                    require(status == 201, f"POST {path}: expected upstream status 201, got {status}")
                    require(body == payload, "Binary request/response body changed")
                    for name, expected in {
                        "x-smoke-method": "POST",
                        "x-smoke-path": path,
                        "x-smoke-request": subdomain,
                        "x-smoke-response": "from-local-endpoint",
                    }.items():
                        require(headers.get(name) == expected, f"Forwarding changed {name}")

                duplicate = start("duplicate-client", client_args)
                require(duplicate.wait(timeout=5) != 0, "Duplicate registration succeeded")
                require(
                    "Subdomain already taken" in (log_dir / "duplicate-client.log").read_text(),
                    "Duplicate client failed for a reason other than subdomain conflict",
                )
                require(request(subdomain)[0] == 200, "Conflict disrupted the original tunnel")

                upstream.shutdown()
                upstream.server_close()
                require(request(subdomain)[0] == 502, "Unavailable local service should return 502")

                stop_process(client)
                wait_for(
                    "disconnected tunnel removal",
                    lambda: request(subdomain)[0] == 404,
                    {"server": server},
                )
                print("PASS: root/path forwarding, request-target rejection, binary bodies, WebSocket registration/rejection, conflict, 404, 502, and disconnect cleanup")
            except BaseException:
                for log in sorted(log_dir.glob("*.log")):
                    print(f"\n--- {log.name} ---\n{log.read_text(errors='replace')}", file=sys.stderr)
                raise


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except Exception as error:
        print(f"FAIL: {error}", file=sys.stderr)
        sys.exit(1)
