# Tunnel

A personal, noncommercial HTTP tunneling tool written in Rust. It forwards webhooks from `*.tunnel.winthermoen.no` to a local development server.

```text
Webhook → nginx on VM → tunnel-server → WebSocket → tunnel-client → localhost:PORT
```

## Project structure

| Package | Purpose |
| --- | --- |
| `server/` | axum server; binary named `tunnel-server` |
| `client/` | clap CLI and Hyper HTTP forwarding; binary named `tunnel-client` |
| `protocol/` | Shared JSON messages, base64 body encoding, request expiry and cancellation |
| `scripts/smoke_test.py` | Local end-to-end test using the real binaries |

[AGENTS.md](AGENTS.md) gives coding agents a short orientation. [implementation-plan.md](implementation-plan.md) is the original design, retained as historical context; its commands and planned features are not the current specification or an agreed roadmap.

## Make commands

Run `make` or `make help` for a grouped overview of build, verification, local development, and maintenance commands, with configuration and examples. Help uses color in terminals, plain text when redirected, and respects `NO_COLOR=1`. The Makefile works with the GNU Make bundled with macOS and available on Linux.

```bash
make build             # Debug build
make release           # Optimized server and client
make release-server    # Optimized server only
make release-client    # Optimized client, installed as /usr/local/bin/tunnel
make bump-patch        # Increment the shared patch version and update Cargo.lock
make verify            # Workspace tests, then the local smoke test (CI test job)
make audit             # Dependency advisories (requires cargo-audit; see below)
```

`make release-client` builds the client, then uses `sudo install -m 755` to copy `target/release/tunnel-client` to `/usr/local/bin/tunnel`, replacing the installed command. It may prompt for your password. This target assumes Cargo's default target directory.

The three release targets prompt when the current workspace version has a local Git tag and the build inputs for the selected binaries differ from that tag. This includes uncommitted source changes and new source files. Press **Enter** or **y** to bump the patch and build, or **n** to build the current version. With closed stdin the build keeps the current version. A clean rebuild, a documentation-only change, or a version already bumped for the next release builds without a prompt.

Use `make bump-patch` to update `Cargo.toml` and `Cargo.lock` as a separate step. Commits, tags, and pushes remain explicit.

For local development, run `make server` in one terminal and your application in another (or `make demo-server` to serve the current directory on port 3000). Then connect and make a request from separate terminals:

```bash
make client
make request
```

`make client` defaults to port 3000, subdomain `local`, and `ws://127.0.0.1:2999/`. Use `SUBDOMAIN=` for a random name, or explicitly select the deployed server:

```bash
make client PORT=4985 SUBDOMAIN=test SERVER=wss://tunnel.winthermoen.no/
```

`make request` always calls the local tunnel server on port 2999. `RUST_LOG` can be set as usual, for example `make server RUST_LOG=tunnel_server=debug`. Cargo recipes run sequentially even with `make -j`, since they share a build directory; Cargo still compiles dependencies in parallel. The direct commands below remain available without Make.

## Build

Install Rust/Cargo, then run:

```bash
cargo build --locked --release --workspace
```

The binaries are `target/release/tunnel-server` and `target/release/tunnel-client` with Cargo's default target directory. Individual builds use `--bin tunnel-server` or `--bin tunnel-client`.

`Cargo.lock` pins the dependency versions used for this baseline. Keep it in version control, use `--locked` for normal builds/tests, and update dependencies deliberately. The client uses native TLS, so the build host also needs its platform's TLS development prerequisites (typically OpenSSL development headers and pkg-config on Linux).

## Use the deployed server

With your local application listening on port 3000:

```bash
./target/release/tunnel-client 3000 slack-webhook
```

Requests to `https://slack-webhook.tunnel.winthermoen.no/webhook` are forwarded to `http://localhost:3000/webhook`.

```text
tunnel-client <PORT> [SUBDOMAIN] [--server <SERVER>]
```

- `PORT` is required and positional.
- `SUBDOMAIN` is optional and positional; omitting it generates an eight-character lowercase alphanumeric name.
- `tunnel --version` and `tunnel -v` print the installed package version. They work offline and require no port.
- `--server` / `-s` defaults to `tunnel.winthermoen.no`. A value without a WebSocket scheme gets `wss://` prepended. For plain local connections, explicitly use `ws://127.0.0.1:2999/`.
- The WebSocket endpoint is `/`, not `/tunnel`.

The printed public tunnel URL currently always uses `tunnel.winthermoen.no`, even when `--server` points to a local or custom server.

## Website and service check

The base domain serves its own website, independently of any connected tunnel clients:

- `https://tunnel.winthermoen.no/` serves the home page. Its CSS, JavaScript, and SVG artwork are served at `/index.css`, `/index.js`, and `/illustrations.svg` with revalidation enabled so reloads pick up server updates.
- `https://tunnel.winthermoen.no/ping` returns HTTP 200 with plain-text `pong` and `Cache-Control: no-store`. This checks that the tunnel service is reachable; it does not check any local app or client connection.
- `https://tunnel.winthermoen.no/status` returns HTTP 200 with JSON containing only `version`, `revision`, and `started_at`, also with `Cache-Control: no-store`. Version is the Cargo package version; revision is the full Git HEAD commit embedded at build time (`unknown` when Git metadata is unavailable). `started_at` is the UTC process start time in RFC 3339 format, fixed until the server restarts.
- These routes and the website assets support GET and HEAD. Other methods return HTTP 405; unknown website paths return HTTP 404.

App subdomains still forward every path to their local app, including `/`, `/ping`, and `/status`. WebSocket upgrades at `/` still connect tunnel clients on the base domain. Website hostname matching is case-insensitive and accepts an optional port or trailing DNS dot.

The website routes are in `server/src/website.rs`. All four files in `server/static/` are embedded in the binary at build time; rebuild and restart the server after changing them. The HTML contains the page structure, `index.css` the styles, `index.js` the interactions, and `illustrations.svg` reusable static artwork. Animated eye groups and generated arrow paths stay in the HTML so JavaScript can control them. Add future website paths to the website router.

To preview just the website, run `python3.15 -m http.server 8000 --bind 127.0.0.1 --directory server/static` and open `http://127.0.0.1:8000/`. Use HTTP for previewing, since browsers restrict external SVG references on `file://` pages.

`server/build.rs` captures the revision during compilation and tracks Git HEAD and refs so incremental builds refresh it after commits or checkouts. It also supports linked worktrees and detached HEADs. The revision identifies the checkout's HEAD; uncommitted edits are not represented. The running server does not invoke Git.

To check a locally running server without connecting any tunnel clients:

```bash
curl -i -H 'Host: tunnel.winthermoen.no' http://127.0.0.1:2999/ping
curl -i -H 'Host: tunnel.winthermoen.no' http://127.0.0.1:2999/status
```

## Local development and verification

Run the workspace tests and local smoke test:

```bash
cargo test --workspace --locked
python3.15 scripts/smoke_test.py
```

GitHub Actions runs the workspace tests, local smoke test, and a separate dependency advisory check on pushes, pull requests, and manual runs. CI explicitly selects Python 3.15 for the smoke test. See the [CI workflow](.github/workflows/ci.yml) for its configuration.

The workspace tests include a real-client regression test with a mock WebSocket server and two loopback destinations. It verifies that unsupported targets open no HTTP connections and that valid paths containing `@` or `//` retain their path/query and reach only the configured port, even when the tunnel server's validation is bypassed.

Request lifecycle tests also exercise eight concurrent local requests, immediate overload rejection, responsive pings, expiry before dispatch, header/body deadlines, cancellation, capacity recovery, and worker cleanup on disconnect. Server tests check the shared 30-second deadline, cancellation messages, and expired or stalled socket writes. Both peers reject older protocol versions during registration.

The advisory check uses `cargo-audit` 0.22.2 to check `Cargo.lock` against the current RustSec database. It fails on vulnerabilities and warnings, including unsound or unmaintained dependencies and yanked releases. To run the same check locally:

```bash
cargo install --locked cargo-audit --version 0.22.2
make audit
```

The audit requires network access to refresh the advisory database and registry information. `make verify` runs the functional tests; run `make audit` separately for the dependency check.

The smoke test uses Python 3.15 with no third-party Python packages. Make defaults to `python3.15`; set `PYTHON=/path/to/python3.15` if needed. It builds both binaries with `--locked`, starts the server on `127.0.0.1:2999`, starts a sample HTTP endpoint on a free loopback port, and connects a client using an explicit local WebSocket URL. It checks:

- WebSocket registration and malformed handshake rejection.
- A silent connection held open in both directions for the production 75-second timeout. Both peers time out independently, a healthy idle tunnel stays connected, and a replacement client reclaims the released name and forwards HTTP.
- Base-domain home page and uncached service ping/status before client registration, with connected clients, after the local app stops, and after clients disconnect; exact status fields, build metadata, stable start time until restart, host isolation, and base-domain WebSocket upgrades.
- GET and POST forwarding at `/` and other paths, including query strings; HEAD and OPTIONS at `/`.
- HTTP 400 rejection of authority-form, absolute-form, and `*` targets, before and after client registration; forwarding of paths containing `@` and `//`.
- POST method, path/query, request header, and binary body forwarding.
- Response status, header, and binary body forwarding.
- Missing tunnel (404), duplicate registration rejection, unavailable local service (502), and tunnel removal after the client exits.
- Concurrent forwarding while local requests stall before headers and during body delivery; both return 504 at the production 30-second deadline, and the tunnel remains usable afterward. These cases run together and add approximately 30 seconds to the smoke test.

All test HTTP/WebSocket traffic stays on loopback; no VM, DNS setup, or nginx is needed. Cargo may download locked dependencies on the first build. The script refuses to run if port 2999 is occupied, bounds startup/request waits, prints child-process logs on failure, and cleans up its processes and temporary files. Run only one smoke test at a time because the server's port is fixed.

These checks do not cover nginx/TLS, long-lived connection health, sustained load, or every HTTP edge case.

For manual testing, run these in separate terminals:

```bash
cargo run --locked --bin tunnel-server
```

```bash
python3.15 -m http.server 3000 --bind 127.0.0.1
```

```bash
cargo run --locked --bin tunnel-client -- 3000 local --server ws://127.0.0.1:2999/
```

Then request a path using a Host header to select the tunnel:

```bash
curl -i -H 'Host: local.tunnel.winthermoen.no' http://127.0.0.1:2999/README.md
```

Run the sample HTTP server from the repository root for this example. Port 2999 must be free before starting the tunnel server.

## Current behavior and limitations

- The server binds to `127.0.0.1:2999`; this is currently hardcoded. The base domain serves the website; other hosts select a tunnel using the first label of the HTTP Host header.
- Ordinary HTTP requests on app subdomains are forwarded at every path, including `/`, `/ping`, and `/status`. At `/`, requests with `Upgrade: websocket` instead establish the tunnel client's WebSocket connection, including on the base domain; malformed handshakes are rejected.
- Registration and pending responses live in memory. Requests are matched to responses by UUID and share one 30-second forwarding deadline, starting after request-body collection and before queueing. Server queueing, socket transmission, local connection, response headers and response-body collection all consume that budget; receiving a request does not start a fresh 30 seconds.
- The server sends a WebSocket ping every 25 seconds. After 75 seconds without a pong it closes the tunnel and releases the subdomain. After 75 seconds without an incoming relay frame the client logs a heartbeat timeout and exits with a failure status. A supervisor such as systemd can then restart it.
- The client handles up to eight forwarded requests concurrently, with no client waiting queue. Additional requests receive 503 immediately. Responses can finish out of order. Pings and cancellation continue to be processed while local HTTP requests are running.
- The client replaces the original Host header and supports GET, POST, PUT, DELETE, PATCH, HEAD, and OPTIONS; other method names currently fall back to GET.
- Forwarding accepts only origin-form request targets: a path beginning with `/` and an optional query. Authority-form targets (including CONNECT), absolute URLs, and `*` are rejected with HTTP 400. The client independently validates protocol targets and constructs the destination with a fixed `http` scheme and `localhost:PORT` authority; `@` and `//` in paths cannot select another destination.
- Request/response bodies are buffered in full. Header maps store one string per name, so repeated headers are not preserved. Streaming and downstream WebSocket proxying are not implemented.
- There is no authentication or persistent subdomain ownership. Knowing or guessing an available subdomain is enough to claim it.

### Tunnel forwarding errors

| Result | Meaning |
| --- | --- |
| HTTP 400 | Invalid/unsupported request target, missing/invalid Host header, or unreadable request body |
| HTTP 404 | No connected client for the selected tunnel |
| HTTP 500 | Forwarding/channel failure or a client-side request/response handling error |
| HTTP 502 | Client could not connect to the local HTTP service |
| HTTP 503 | All eight client request workers are occupied; the request was not forwarded locally |
| HTTP 504 | The shared forwarding deadline expired |
| Registration failure | Subdomain already taken; a JSON `RegisterResponse` with `success: false`, followed by client exit. This is not an HTTP 409. |

Wire expiries use UTC Unix milliseconds, so the VM and client clocks must be reasonably synchronized (for example, with their normal automatic time synchronization). Each process uses a monotonic timer for the remaining budget. The client never grants more than 30 seconds, even if a peer supplies a later expiry. The server drops requests that expire in its queue and sends `cancel_request` when its deadline expires; the client rejects already-expired requests and stops its local forwarding operation on expiry or cancellation. Closing the tunnel cancels its workers and releases pending server waiters. If a request's socket write stalls past its deadline, the server closes that tunnel connection to avoid later flushing stale request data. For an unsupervised client, rerun the same command to reconnect.

Cancellation cannot undo a request already delivered to the local application, which may continue processing after the HTTP caller receives 504. Webhooks with side effects should still use their usual idempotency handling. Upload collection is outside the forwarding deadline, and request/response byte limits remain unimplemented.

The current wire protocol is version 2. Update both server and client together: registration rejects older peers, which cannot enforce shared expiry and cancellation. Requests carry a required `expires_at_unix_ms` field; cancellation carries the matching request UUID.

## Logging

Both binaries already log connection and request activity. Set `RUST_LOG` to adjust verbosity:

```bash
RUST_LOG=tunnel_server=debug ./target/release/tunnel-server
RUST_LOG=tunnel_client=debug ./target/release/tunnel-client 3000 local
```

The module filters use the binary names with underscores, not the Cargo package names `server` and `client`.

## Deployment notes

The owner maintains a Git clone on the VM, connects over SSH, and runs `git pull`. Services are managed with systemd. nginx handles public HTTPS and proxies to the loopback server.

For the next deployment, use this outline after identifying the existing unit and its executable path:

1. SSH to the VM and enter the existing checkout; inspect its working tree and revision before pulling.
2. Pull the intended revision and build with `cargo build --locked --release --bin tunnel-server`.
3. If the unit's `ExecStart` uses a separately installed binary, update that binary using the existing installation procedure.
4. Restart the existing systemd unit; check its status and recent logs. `systemctl cat UNIT`, `systemctl status UNIT`, and `journalctl -u UNIT -n 100 --no-pager` are useful inspection commands; replace `UNIT` with the actual unit name.

The SSH destination, checkout/install paths, unit name, exact nginx configuration, and revision of the running binary have not been verified from this repository. A checkout's `git rev-parse HEAD` alone does not identify an already-running binary. VM-specific operations can be established when deployment work is needed; local development does not depend on them.
