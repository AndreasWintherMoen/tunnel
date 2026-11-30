#!/usr/bin/env python3.15
"""Exercise the real tunnel binaries over loopback; no VM or Python packages needed."""

from contextlib import ExitStack
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import queue
from pathlib import Path
from select import select
import socket
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import uuid


ROOT = Path(__file__).resolve().parents[1]
SERVER_ADDRESS = ("127.0.0.1", 2999)
SERVER_URL = "ws://127.0.0.1:2999/"
WEBSITE_HOST = "tunnel.winthermoen.no"
WEBSITE_ASSETS = {
    "/index.css": "text/css; charset=utf-8",
    "/index.js": "text/javascript; charset=utf-8",
    "/illustrations.svg": "image/svg+xml",
}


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


def request(subdomain, path="/ready", method="GET", body=None, headers=None, timeout_seconds=2):
    connection = HTTPConnection(*SERVER_ADDRESS, timeout=timeout_seconds)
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


def website_request(path, method="GET", headers=None):
    return request("", path, method, headers={"Host": WEBSITE_HOST, **(headers or {})})


def check_website(expected_status=None):
    status, headers, body = website_request("/")
    require(status == 200, "Website home page failed")
    require(headers.get("content-type", "").startswith("text/html"), "Home page is not HTML")
    require(body == (ROOT / "server/static/index.html").read_bytes(),
            "Home page does not match the embedded static HTML")
    for path, content_type in WEBSITE_ASSETS.items():
        status, headers, body = website_request(path)
        require(status == 200, f"Website asset {path} failed")
        require(headers.get("content-type") == content_type, f"Wrong content type for {path}")
        require(headers.get("cache-control") == "no-cache", f"Asset {path} must be revalidated")
        require(body == (ROOT / "server/static" / path.lstrip("/")).read_bytes(),
                f"Asset {path} does not match the embedded file")

    status, headers, body = website_request("/status")
    require(status == 200, "Service status failed")
    require(headers.get("content-type", "").startswith("application/json"), "Status is not JSON")
    require(headers.get("cache-control") == "no-store", "Service status must not be cached")
    metadata = json.loads(body)
    require(set(metadata) == {"version", "revision", "started_at"}, "Status exposed unexpected fields")
    require(all(isinstance(value, str) and value for value in metadata.values()), "Invalid status fields")
    require(metadata["started_at"].endswith("Z"), "Start time must be UTC")
    if expected_status is not None:
        require(metadata == expected_status, "Status changed without a server restart")

    for host in (WEBSITE_HOST, WEBSITE_HOST.upper(), f"{WEBSITE_HOST}:2999", f"{WEBSITE_HOST}.:2999"):
        status, headers, body = website_request("/ping?check=1", headers={"Host": host})
        require(status == 200 and body == b"pong\n", f"Service ping failed for {host}")
        require(headers.get("cache-control") == "no-store", "Service ping must not be cached")
        require(headers.get("content-type", "").startswith("text/plain"), "Ping is not plain text")
        require("x-smoke-path" not in headers, "Service ping reached a local app")
        status, _, body = website_request("/status?check=1", headers={"Host": host})
        require(status == 200 and json.loads(body) == metadata, f"Service status failed for {host}")

    for path in ("/", "/ping", "/status", *WEBSITE_ASSETS):
        status, headers, body = website_request(path, "HEAD")
        require(status == 200 and body == b"", f"Website HEAD {path} failed")
        if path in ("/ping", "/status"):
            require(headers.get("cache-control") == "no-store", f"HEAD {path} must not be cached")
        status, headers, _ = website_request(path, "POST")
        require(status == 405 and "GET" in headers.get("allow", ""), f"Website POST {path} should return 405")

    require(website_request("/missing")[0] == 404, "Unknown website path should return 404")
    return metadata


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
        if self.path in ("/f4/stall-headers", "/f4/stall-body"):
            self.server.f4_entered.put(self.path)
            try:
                if self.path.endswith("body"):
                    self.send_response(200)
                    self.send_header("Content-Length", "100")
                    self.end_headers()
                    self.wfile.write(b"x")
                    self.wfile.flush()
                self.server.f4_release.wait(timeout=40)
                if self.path.endswith("body"):
                    self.wfile.write(b"x" * 99)
                else:
                    self.reply(200, b"released")
            except (BrokenPipeError, ConnectionResetError):
                pass  # Deadline cancellation can close the local connection.
            return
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


def check_forwarding_deadline(subdomain, upstream):
    # Both real binaries enforce the production 30-second budget. Run the two
    # stalls together, using a threaded local app so it cannot serialize them.
    with ThreadPoolExecutor(max_workers=2) as workers:
        started = time.monotonic()
        futures = [workers.submit(request, subdomain, path, timeout_seconds=35)
                   for path in ("/f4/stall-headers", "/f4/stall-body")]
        try:
            entered = {upstream.f4_entered.get(timeout=3) for _ in range(2)}
            require(entered == {"/f4/stall-headers", "/f4/stall-body"}, "Requests were serialized")
            require(request(subdomain)[0] == 200, "Stalled requests blocked ordinary forwarding")
            for future in futures:
                require(future.result(timeout=35)[0] == 504, "Stalled request did not expire with 504")
            require(28 <= time.monotonic() - started < 35, "Forwarding did not use the 30-second budget")
        finally:
            upstream.f4_release.set()
    require(request(subdomain, "/after-expiry", "POST", b"still alive")[0] == 201,
            "Tunnel did not recover after request expiry")


def check_heartbeat_recovery(start, server, client_binary, local_port, name, log_dir):
    client_args = [client_binary, str(local_port), name, "--server"]
    client_log = log_dir / "silent-client.log"
    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(5)
        proxy_url = f"ws://127.0.0.1:{listener.getsockname()[1]}/"
        client = start("silent-client", [*client_args, proxy_url])
        client_socket, _ = listener.accept()
        with client_socket, socket.create_connection(SERVER_ADDRESS, timeout=5) as relay_socket:
            peers = {client_socket: relay_socket, relay_socket: client_socket}

            def forward_registration():
                for source in select(list(peers), [], [], 0.05)[0]:
                    data = source.recv(65536)
                    require(data, "Connection closed during proxied registration")
                    peers[source].sendall(data)
                return "Tunnel active:" in client_log.read_text()

            wait_for("proxied registration", forward_registration, {"client": client, "server": server})
            # Leave both TCP sockets open. Neither peer can see the other's frames or EOF.
            silent_since = time.monotonic()
            server_log = log_dir / "server.log"
            client_expired = server_expired = False
            while time.monotonic() - silent_since < 85:
                client_expired = client.poll() is not None
                server_expired = f"Heartbeat timeout for {name}:" in server_log.read_text()
                if client_expired or server_expired:
                    require(time.monotonic() - silent_since >= 70, "Heartbeat expired too early")
                if client_expired and server_expired:
                    break
                time.sleep(0.1)

            require(client_expired and client.returncode == 1 and "Heartbeat timeout" in client_log.read_text(),
                    "Silent client did not exit with a heartbeat failure")
            require(server_expired, "Relay failed to expire the silent client independently")
            require(request(name)[0] == 404, "Relay kept the expired registration")
            replacement = start("replacement-client", [*client_args, SERVER_URL])
            wait_for("replacement client forwarding HTTP", lambda: request(name)[0] == 200,
                     {"server": server, "client": replacement})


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
                upstream.f4_entered = queue.Queue()
                upstream.f4_release = threading.Event()
                cleanup.callback(upstream.server_close)
                threading.Thread(target=upstream.serve_forever, daemon=True).start()
                cleanup.callback(upstream.shutdown)
                cleanup.callback(upstream.f4_release.set)

                before_start = datetime.now(timezone.utc)
                server = start("server", [binaries["tunnel-server"]])
                wait_for("server startup", server_listening, {"server": server})
                initial_status = check_website()
                require(before_start <= datetime.fromisoformat(initial_status["started_at"]) <= datetime.now(timezone.utc),
                        "Start time does not match process startup")
                version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
                require(initial_status["version"] == version, "Status has the wrong package version")
                try:
                    revision = subprocess.check_output(
                        ["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT, stderr=subprocess.DEVNULL, text=True,
                    ).strip()
                except (FileNotFoundError, subprocess.CalledProcessError):
                    revision = "unknown"
                require(initial_status["revision"] == revision, "Status has a stale or incorrect build revision")
                require(request(subdomain)[0] == 404, "Missing tunnel should return 404")
                require(request(subdomain, "/")[0] == 404, "Missing root tunnel should return 404")
                for path in ("/ping", "/status", *WEBSITE_ASSETS):
                    require(request(subdomain, path)[0] == 404, f"Unregistered app {path} must not serve the website")
                    for host in ("tunnel.winthermoen.no.example", "not-tunnel.winthermoen.no"):
                        require(website_request(path, headers={"Host": host})[0] == 404,
                                f"Unrelated hostname must not serve the website: {host}")

                # The website and the real tunnel protocol share the base-domain root.
                handshake = {
                    "Connection": "Upgrade", "Upgrade": "WebSocket", "Sec-WebSocket-Version": "13",
                }
                require(website_request("/", headers=handshake)[0] == 400,
                        "Base-domain malformed WebSocket handshake should return 400")
                status, headers, _ = website_request("/", headers={
                    **handshake, "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
                })
                require(status == 101 and headers.get("upgrade", "").lower() == "websocket",
                        "Base-domain WebSocket upgrade was intercepted by the website")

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
                    require(website_request(target, method)[0] == 400,
                            f"Website should reject unsupported target: {method} {target}")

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
                    "/", "/ping", "/ping?check=1", "/?signature=a%2Bb&retry=1", "/hooks/user@example.com//event",
                    "/status", "/status?check=1", *WEBSITE_ASSETS,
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

                # Even a client named "tunnel" must not take over the base-domain website.
                named_tunnel = start("named-tunnel-client", [
                    binaries["tunnel-client"], str(upstream.server_port), "tunnel", "--server", SERVER_URL,
                ])
                wait_for(
                    "tunnel-named client registration",
                    lambda: request("tunnel", "/ping")[0] == 200,
                    {"server": server, "client": named_tunnel},
                )
                require(request("tunnel", "/ping")[2] == b"local endpoint ready",
                        "Nested tunnel subdomain should still forward /ping")
                check_website(initial_status)

                with ThreadPoolExecutor(max_workers=1) as workers:
                    deadlines = workers.submit(check_forwarding_deadline, subdomain, upstream)
                    check_heartbeat_recovery(start, server, binaries["tunnel-client"], upstream.server_port,
                                             f"{subdomain}-silent", log_dir)
                    deadlines.result()
                require(request("tunnel")[0] == 200, "Healthy idle tunnel lost its registration")

                upstream.shutdown()
                upstream.server_close()
                require(request(subdomain)[0] == 502, "Unavailable local service should return 502")
                check_website(initial_status)

                stop_process(client)
                stop_process(named_tunnel)
                wait_for(
                    "disconnected tunnel removal",
                    lambda: request(subdomain)[0] == 404,
                    {"server": server},
                )
                check_website(initial_status)

                stop_process(server)
                before_restart = datetime.now(timezone.utc)
                server = start("server-restarted", [binaries["tunnel-server"]])
                wait_for("server restart", server_listening, {"server": server})
                restarted_status = check_website()
                require(before_restart <= datetime.fromisoformat(restarted_status["started_at"]) <= datetime.now(timezone.utc),
                        "Start time was not refreshed on restart")
                require(restarted_status["started_at"] != initial_status["started_at"], "Restart kept the old start time")
                for key in ("version", "revision"):
                    require(restarted_status[key] == initial_status[key], f"Restart changed build metadata: {key}")
                print("PASS: base-domain website/ping/status, build metadata, restart time, host isolation, root/path forwarding, request-target rejection, binary bodies, WebSocket registration/rejection, conflict, 404, 502, concurrent forwarding, 30-second header/body deadlines, heartbeat expiry on both peers, same-name recovery, and disconnect cleanup")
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
