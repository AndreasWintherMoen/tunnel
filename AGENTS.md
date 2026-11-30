# AGENTS.md

## Scope and sources of context

Tunnel is a personal, noncommercial HTTP tunneling tool for forwarding webhooks to local development servers. It is unlikely to have other users. Upcoming features will be discussed with the owner; the old plan's future-feature list is not an approved backlog.

Read [README.md](README.md) for current commands, behavior, limitations, and brief deployment notes. [implementation-plan.md](implementation-plan.md) is historical design context and contains superseded CLI/endpoint details. Ask about product intent or VM details that cannot be established from code; do not invent them.

## Architecture and code map

```text
Webhook → nginx on VM → tunnel-server → WebSocket → tunnel-client → localhost:PORT
```

- `server/src/main.rs`: axum server, WebSocket registration, in-memory subdomain registry, HTTP forwarding, pending response channels, and heartbeat sender.
- `server/src/website.rs`: base-domain website routes; `/` embeds `server/static/index.html`, with embedded `index.css`, `index.js`, and `illustrations.svg` assets alongside it. `/ping` checks the tunnel service independently of clients, and `/status` exposes only version, build revision, and UTC process start time. `protocol/build.rs` embeds the Git revision for the relay status endpoint.
- `client/src/main.rs`: clap arguments, WebSocket client, and eight concurrent Hyper forwarding workers with expiry/cancellation.
- `protocol/src/lib.rs`: versioned serde message enums, base64 body encoding, shared 30-second forwarding deadline, and protocol tests.
- `client/tests/request_lifecycle.rs` and `server/src/tests.rs`: request concurrency, expiry, cancellation, socket-write deadlines, and protocol compatibility regressions.
- `scripts/smoke_test.py`: local end-to-end verification with the real client/server binaries and a sample HTTP endpoint.
- `.github/workflows/ci.yml`: protocol and smoke tests plus a separate dependency advisory check on GitHub-hosted Ubuntu for pushes, pull requests, and manual runs; no VM access or deployment.

The server maps a subdomain to a socket-message channel and pending UUID/oneshot response channels, protected by Tokio locks. Protocol messages are JSON with a snake_case `type` tag: `register`, `register_response`, `http_request`, `http_response`, and `cancel_request`. Byte bodies are base64 strings. Protocol version 2 is checked during registration on both peers; update both binaries together.

## Commands

`make help` lists the build, verification, and local development shortcuts. `make verify` runs the workspace tests followed by the local smoke test, matching the CI test job. `make audit` runs `cargo audit --deny warnings` separately; install the CI version with `cargo install --locked cargo-audit --version 0.22.2`. `make client` defaults to loopback; override `PORT`, `SUBDOMAIN`, and `SERVER` explicitly as needed. The Makefile serializes recipes sharing Cargo's target directory.

```bash
cargo build --locked --workspace
cargo build --locked --release --bin tunnel-server
cargo build --locked --release --bin tunnel-client
cargo test --workspace --locked
python3.15 scripts/smoke_test.py
```

Before deploying a changed client or relay, compare its build inputs with the latest release tag and ask Andreas whether to bump the version if the change still uses a released version. Honor his answer. `make bump-patch` updates the workspace version and lockfile.

Package names are `server`, `client`, and `protocol`; binary names are `tunnel-server` and `tunnel-client`. Keep `Cargo.lock` in version control and use `--locked` for ordinary builds/tests.

The client syntax is `tunnel-client <PORT> [SUBDOMAIN] [--server <SERVER>]`. The default server is `wss://tunnel.winthermoen.no/`. For local work, explicitly select loopback:

```bash
cargo run --locked --bin tunnel-client -- 3000 local --server ws://127.0.0.1:2999/
```

The smoke test uses Python 3.15 and needs free port 2999. CI explicitly selects Python 3.15, and Make defaults to `python3.15` (override `PYTHON` for a different interpreter path). It builds the binaries, uses only local HTTP/WebSocket connections, and cleans up its children. Do not run multiple smoke tests concurrently or point tests at the VM by default. Independent read-only checks can run concurrently; Cargo build/test commands sharing a target directory should run in sequence to avoid contention.

## Behavior to account for when changing code

- The server binds to `127.0.0.1:2999`. The WebSocket endpoint is `/`, selected by `Upgrade: websocket`; malformed handshakes are rejected. Ordinary HTTP on the base domain `tunnel.winthermoen.no` uses a separate website router (`/`, the three explicit static assets, uncached `/ping`, and uncached `/status`); other hosts use the first Host label to select a tunnel. App paths including `/ping`, `/status`, and the asset paths are forwarded unchanged. Website hostname matching ignores case and accepts an optional port or trailing DNS dot.
- There is no authentication, subdomain validation, or persistent ownership. Duplicate claims are rejected in a JSON registration response, not with HTTP 409.
- Each request has one 30-second forwarding deadline, starting after upload collection and before server queueing. `expires_at_unix_ms` carries UTC expiry to the client; clocks must be reasonably synchronized. Both processes use monotonic timers locally. Expired queued requests are discarded, timeout sends cancellation, and a socket write that exceeds its deadline closes the connection.
- The server pings every 25 seconds and releases a subdomain after 75 seconds without a pong. A client that receives no relay traffic for 75 seconds exits with a failure status so its supervisor can restart it.
- The client runs up to eight requests concurrently and rejects excess work with 503 without queueing locally. The receive loop stays responsive to pings and cancellation. A single remaining deadline covers connection, headers and body collection; expiration returns 504. Workers are cancelled on disconnect, but delivered application side effects cannot be undone. Bodies remain fully buffered and repeated headers collapse into a single map entry.
- Only origin-form path/query targets are forwarded; authority-form, absolute-form, and `*` targets return HTTP 400. The client must validate protocol targets independently and construct the fixed localhost destination structurally. `client/tests/request_targets.rs` tests this boundary with the real client and a mock WebSocket server.
- Logging is already implemented. `RUST_LOG=tunnel_server=debug` and `RUST_LOG=tunnel_client=debug` use the correct module names.

## Deployment context

The owner SSHes to a Git checkout on the VM and pulls changes; systemd manages services. VM-specific unit names, installation paths, and the deployed binary revision are not recorded or verified here. Local development and verification need no VM access. Establish those details when a task actually involves deployment.
