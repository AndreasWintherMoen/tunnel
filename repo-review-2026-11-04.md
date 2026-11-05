**Tunnel repository review — 4 November 2026**

**Scope and confidence.** Reviewed all three Rust packages, their manifests and lockfile, the smoke harness, Makefile, CI workflow, README, agent guidance, historical implementation plan, and tracked review-skill files. Static review was supplemented by the existing checks, a fresh dependency audit, and temporary loopback-only probes using the actual binaries. “Reproduced” below means observed locally with this revision. “Source-confirmed” means the implementation establishes the behavior but its maximum impact was not exercised.

No public endpoint, VM, nginx configuration, systemd unit, production traffic, or deployed binary was inspected or tested. The public path can reject, normalize, or limit requests before they reach this code; those protections remain unknown. All probe services were temporary and were stopped. Build products, audit caches, scripts, and logs were placed outside the repository.

| ID | Priority | Finding | Evidence |
| --- | --- | --- | --- |
| F1 | High | Request target can escape the configured localhost port | Reproduced with real server/client and a separate mock server |
| F2 | High, if registration is publicly reachable | Unauthenticated clients can claim an available webhook name and receive its traffic | Reproduced; documented design limitation |
| F3 | High | Body buffering and queues have no application resource budget | Source-confirmed; no OOM test attempted |
| F4 | High | A stalled local request blocks the tunnel; expired requests can execute later | Reproduced |
| F5 | Medium | A roughly 12 MiB payload can exceed WebSocket frame limits and disconnect the tunnel | Reproduced with 13 MiB in each direction |
| F6 | Medium | Failed registration acknowledgement leaves a permanent stale claim | Reproduced in 30 of 30 reset attempts |
| F7 | Medium | HTTP cancellation leaks pending entries; disconnect does not promptly release waiters | Cancellation leak reproduced; disconnect ownership confirmed in code |
| F8 | Medium | Registration and connection liveness lack enforced deadlines | Source-confirmed |
| F9 | Medium | Repeated headers are lost and connection-specific headers are forwarded | Reproduced |
| F10 | Low | Malformed response metadata panics a request task | Reproduced; server process survived |

**F1 — High: request targets can escape the configured local destination.**

The client constructs its URL by concatenating `http://localhost:`, the configured port, and the untrusted request URI in [client forwarding, line 224](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:224). The server supplies `uri.to_string()` without restricting the request-target form in [request construction, line 352](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:352).

A target beginning with `@` turns the intended localhost authority into URL user information. For example, a client configured for port 58979 receives `@127.0.0.1:58980`; the resulting URL is `http://localhost:58979@127.0.0.1:58980`. Hyper connects to port 58980. The caller has crossed the advertised boundary of “expose this one local port.”

The local reproduction sent this request to the real server on loopback, with a real client configured for 58979 and a second harmless HTTP service on 58980:

```http
GET @127.0.0.1:58980 HTTP/1.1
Host: basic.tunnel.winthermoen.no
Connection: close
```

The result was HTTP 200 from port **58980**, whose handler observed `GET /` and `Host: 127.0.0.1:58980`. A separate mock tunnel server sent a protocol URI of `@127.0.0.1:58980/private`; the real client reached `/private` on that alternate port too. All destinations used in testing were loopback.

This establishes unauthorized destination selection, including a plausible path to other local or private-network HTTP services. It does **not** establish that the unusual HTTP target survives the deployed nginx configuration, or that a particular internal service is exploitable. The direct loopback HTTP reproduction established access to `/`; the arbitrary-path case was demonstrated through a mock protocol server.

**Recommended correction:** validate request targets and construct the outbound URI structurally. Only the validated origin-form path/query should come from the message; scheme and authority must remain fixed to the configured destination. Reject unsupported authority-form, absolute-form, and `*` requests explicitly, or implement their semantics deliberately. Test legitimate paths containing `@` and `//` as well as malicious authority inputs. Apply the restriction in the client even if the server also validates it.

**F2 — High when reachable: registration provides no authentication or durable ownership.**

[WebSocket upgrade, line 84](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:84) and [registration, line 107](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:107) accept a peer without credentials. A string naming an available subdomain is enough to become its recipient. The duplicate check and insertion are atomic, so this does not overwrite an actively connected owner's claim.

In a local probe, an unauthenticated WebSocket peer registered `unowned`, received a subsequent POST body (`private-event`), and supplied the response returned to the HTTP caller. An attacker able to access the registration endpoint can similarly preclaim an expected name or claim it while the legitimate client is offline, exposing future webhook payloads and headers. Predictable names and disconnections make this relevant even for one owner. Random names reduce guessing; they do not establish ownership.

**Recommended correction:** a single-owner registration secret and a small allowed-name policy are sufficient for this product's scope. Authentication belongs on the control connection; it need not prevent external webhook providers from posting ordinary HTTP requests. Verify whether nginx already restricts registration before describing the deployed service as publicly claimable. Local applications should still validate their expected webhook signatures, since registration authentication does not authenticate incoming webhook senders.

**F3 — High: buffering and queueing have no effective application resource budget.**

The server collects HTTP bodies with `usize::MAX` in [body collection, line 322](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:322). Its request channel and serialized WebSocket channel are both unbounded ([line 127](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:127), [line 155](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:155)). The client fully collects local response bodies without a byte cap in [line 270](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:270) and uses an unbounded outgoing channel in [line 132](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:132).

Large uploads, endless local responses, many simultaneous requests, or a peer that stops reading can accumulate memory. An unbounded intermediate channel also prevents socket backpressure from propagating to HTTP admission. The 30-second timer begins after body collection and enqueueing; it neither limits upload duration nor removes queued request data. Individual WebSocket frame limits do not bound the total application queue.

JSON/base64 increases the payload by approximately one third before metadata, and collection/serialization introduce additional copies. Exact peak memory depends on scheduling and buffering; this review did not attempt to exhaust workstation memory or claim a measured production capacity. nginx might constrain uploads, but it cannot by itself bound local response generation or all internal queues.

**Recommended correction:** enforce request and response byte limits during collection, bounded queues with a byte budget, per-tunnel and global admission limits, and bounded body-read/write time. Return defined size/overload errors rather than retaining unlimited work. For this small tool, bounded buffering is a reasonable first fix; streaming is not a prerequisite. Ensure every queue in the chain participates in backpressure.

**F4 — High: one stalled request blocks the tunnel, and timed-out work can still execute.**

The client awaits forwarding inside its sole WebSocket receive loop ([line 161](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:161)). Neither [the local request, line 260](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:260) nor [response collection, line 270](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:270) has an application deadline. While either waits, the client cannot read another request or process incoming heartbeat/control frames. The server's response timeout does not cancel that local operation or invalidate requests already sent to the client.

The probe held the first local request open and queued a POST behind it. Both HTTP callers received **504 after 30.00 seconds**. The POST had not reached the local service at that point. After releasing the first request, the queued POST executed. This can produce side effects after reported failure and duplicate processing when a webhook sender retries.

The serial bottleneck is also measurable without a hang: eight concurrent requests to a handler that sleeps 100 ms completed in **0.107 seconds directly** and **0.851 seconds through one tunnel**, with all responses 200. These are single-run debug-build observations illustrating serialization, not release throughput benchmarks. More CPU cores do not fix an await that serializes each tunnel's work.

**Recommended correction:** keep WebSocket reception/control handling responsive while a bounded number of request workers run. Apply one end-to-end request budget across queueing, connection, response headers, and body collection; drop expired work before starting it. Propagate cancellation/expiry through the protocol where necessary. An already delivered HTTP side effect cannot always be undone, so this must not be presented as exactly-once delivery; webhook idempotency remains useful. If preserving serial execution is intentional, retain a bounded worker and queue with explicit expiry rather than blocking the control loop.

**F5 — Medium: oversized messages terminate the whole tunnel.**

[Server serialization, line 170](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:170) and [client serialization, line 173](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:173) each send a complete JSON payload as one text frame. The locked tungstenite 0.24.0 defaults to a 16 MiB incoming frame limit and a 64 MiB message limit, and its text writer emits one frame. Base64 makes a 12 MiB body reach 16 MiB before JSON overhead. These details were checked in the local dependency source and [the versioned upstream implementation](https://raw.githubusercontent.com/snapview/tungstenite-rs/v0.24.0/src/protocol/mod.rs).

A **13 MiB upload** caused the real client to report `Message too long: 18175548 > 16777216` and close. A **13 MiB local response** caused the equivalent server-side failure. Subsequent requests to each tunnel returned 404. The triggering callers exceeded the probe's four-second wait; they did not receive a controlled size error. This is an availability failure for the entire connection, even if ordinary webhook payloads are usually much smaller.

**Recommended correction:** define coherent application body, encoded-message, and frame limits. Reject oversized bodies before constructing an invalid frame, preserving the tunnel for subsequent requests. Merely increasing the WebSocket limit leaves F3 unresolved. Add boundary tests below, at, and above the chosen limits in both directions.

**F6 — Medium: failed registration acknowledgement permanently reserves the name.**

The server inserts the connection in [line 129](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:129), then sends its acknowledgement. If that send fails, [line 149](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:149) returns without reaching the cleanup at [line 280](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:280). The registry retains a sender whose receiver has been dropped.

Resetting the socket immediately after registration reproduced this in **30 of 30 local attempts**: the log recorded acknowledgement failure, and a subsequent connection was rejected as “Subdomain already taken” for every affected name. There is no remaining handler that will later remove these entries. The current recovery is a server restart. The outcome is timing-dependent in general; 30/30 describes this probe only.

**Recommended correction:** make registration ownership and cleanup cover every exit after insertion, including acknowledgement failure. Use a connection identity if cleanup can race with later re-registration. Add a reset-during-registration regression test and verify immediate reclaimability without restarting the server.

**F7 — Medium: cancelled requests retain pending entries beyond their deadline.**

A response sender enters the pending map at [line 343](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:343). It is removed on a response, enqueue failure, or execution of the timeout branch. If the HTTP handler is dropped after its connection resets, the timeout future is dropped too; no cleanup branch runs. A connected client that never responds retains the entry.

The probe compared an HTTP request reset after enqueueing with a normal request allowed to reach 504. After **31.51 seconds**, it sent two identical late responses for each UUID. The cancelled UUID produced one “unknown request” warning: the first response still found and removed its entry. The normally timed-out UUID produced two warnings: both were already unknown. This behavior confirms retention after cancellation without modifying the server to inspect its state.

Separately, disconnect cleanup only removes the registry entry. Existing HTTP handlers retain the pending map's `Arc`, including its response senders, so a known disconnect can leave callers waiting for the full timeout. This delay is documented, but the ownership pattern explains it.

**Recommended correction:** make pending-entry expiry/removal independent of the continued polling of the inbound HTTP handler. Clear or explicitly fail pending requests when a connection dies. Test cancellation, normal expiry, response races, and disconnect with requests in flight; each path should release ownership exactly once.

**F8 — Medium: connection establishment and liveness can wait indefinitely.**

The server waits indefinitely for the first registration message at [line 107](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:107). Its heartbeat task enqueues pings at [line 177](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:177), but pong handling at [line 262](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:262) tracks no deadline. Sending into an unbounded channel only shows that its receiver still exists; it does not prove that the peer is responsive. The client likewise lacks an application-level connection/registration deadline ([line 69](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:69), [line 93](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:93)).

Idle unregistered sockets consume resources, and stalled/half-open registered connections can retain a name and queued work. Sender, forwarding, and heartbeat tasks are detached rather than supervised as one connection lifetime. OS or nginx timeouts may eventually intervene; no finite application guarantee exists. This was established from code rather than a long-duration network partition test.

**Recommended correction:** add registration, write, and missed-pong deadlines, plus connection limits appropriate for one owner. Tie the tasks and registry entry to a shared cancellation/lifetime mechanism. Resolve F4's blocked control loop before enforcing short pong deadlines, or legitimate slow upstream work will itself cause disconnections. Reconnection policy can remain a separate product decision.

**F9 — Medium: HTTP header forwarding changes semantics and retains connection controls.**

The [protocol header fields](/Users/andreas/programming/hobby/tunnel/protocol/src/lib.rs:17) hold a single string per name. Both [server request extraction, line 331](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:331) and [client response extraction, line 263](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:263) collect headers into these maps. Repeated values overwrite one another, and `to_str().unwrap_or("")` silently converts values outside the accepted text representation to an empty string.

An upstream response containing `Set-Cookie: first=1` and `Set-Cookie: second=2` arrived with only `second=2`. This can break session/cookie behavior and other repeated metadata. The limitation is documented, but remains material HTTP data loss. Preserve repeated fields and their value order; `Set-Cookie` requires separate field lines. See [RFC 9110 §5.3](https://www.rfc-editor.org/rfc/rfc9110.html#section-5.3).

Only Host is removed when the client copies request headers ([line 239](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:239)); response headers are also replayed wholesale ([server line 379](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:379)). The probe's `Connection: X-Remove` and `X-Remove: forwarded` reached the local application. Conversely, `Connection: X-Hop` and its nominated response field reached the caller. Such fields belong to one connection and must be consumed rather than copied across hops. Forwarding `Connection: close` also defeats reuse of otherwise reusable local HTTP connections. See [RFC 9110 §7.6.1](https://www.rfc-editor.org/rfc/rfc9110.html#section-7.6.1).

**Recommended correction:** represent repeated header values explicitly, preserve permitted byte values or reject unsupported ones explicitly, remove connection-specific fields including names nominated by `Connection`, and let the outgoing HTTP implementation generate appropriate framing. No request-smuggling or authentication bypass was demonstrated from these header defects; Hyper itself performs framing checks. Trailers are also not represented by the current protocol and need an explicit supported/unsupported policy.

**F10 — Low: a peer can panic an HTTP task using invalid response metadata.**

The server accepts a `u16` status and arbitrary header strings from the WebSocket peer, then calls `.unwrap()` on response construction in [line 382](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:382). The protocol type permits values that an HTTP response builder rejects.

A registered test peer replied with status **99**. The HTTP request ended with a disconnected socket, and the server logged a panic at that line. The **server process remained alive**. Invalid header names/values reach the same error path. Severity is limited because the peer normally controls only its own tunnel's responses, and the ordinary client uses already-parsed Hyper responses.

**Recommended correction:** validate status/header metadata, return a controlled gateway/protocol error, and avoid panicking on remote input. Add invalid-status and invalid-header cases. Do not describe this as a demonstrated whole-process crash.

**Additional lower-priority findings.**

- **Unsupported methods silently become GET.** [Client method conversion, line 226](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:226) recognizes seven names and defaults everything else to GET. A local `PROPFIND /method` became a successful upstream `GET /method`. Preserve methods supported by the forwarding layer or reject unsupported ones. Other observed request-target cases were an absolute URL returning 500 and `OPTIONS *` returning 502; F1's target validation should give these deliberate behavior.
- **Responses are decoded twice.** [Server lines 235–243](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:235) deserialize JSON/base64 once to obtain the UUID and again to forward the response, with the second parse under the pending-map write lock. Parse once, remove the sender under a short lock, and move the parsed value. This is a clear avoidable payload-sized CPU/allocation cost, though no percentage speedup was measured.
- **One global lock spans network I/O.** [Duplicate-registration handling, line 113](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:113) keeps the registry write guard while awaiting the rejection send. Move the send after releasing the lock. The response is small; a practical global stall was not reproduced.
- **Routine logs can contain query secrets.** [Client request logging, line 158](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:158) logs the full URI at the default info level. A webhook using a query token/signature exposes it to terminal or service logs. Log the path without query values by default, with deliberate redaction for diagnostics.
- **Unexpected disconnects can exit successfully.** [Client receive-loop error and return, line 202](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:202) breaks to a normal return from `main`. A supervisor configured to restart only on failure may not restart the client. The actual systemd configuration is unknown; distinguish intentional shutdown from unexpected loss in the exit status.
- **Name and Host handling is permissive and case-sensitive.** [Registration](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:109) accepts arbitrary strings; [Host selection](/Users/andreas/programming/hobby/tunnel/server/src/main.rs:299) only splits on the first dot. Invalid names can be registered, DNS case variations can miss a valid name, and unrelated Host suffixes can select it. Normalize and validate labels and the intended host namespace. No deployed Host-based access-control bypass was established.
- **Custom-server output can mislead.** The [printed public URL, line 99](/Users/andreas/programming/hobby/tunnel/client/src/main.rs:99) always names the production domain, even for loopback/custom servers. This is already documented. Distinguish the configured control server from the public URL when the latter cannot be derived reliably.

**Verification results.**

The local environment used Rust 1.99.1, Cargo 1.99.1, Python 3.15.2, and cargo-audit 0.22.2. Cargo outputs were redirected to a temporary target directory and normal builds/tests used the existing lockfile with offline dependency resolution. Build/test/Clippy commands sharing that directory ran sequentially; the independent audit and source reviews ran concurrently. Only one local tunnel server occupied port 2999 at a time.

| Check | Result | What it establishes |
| --- | --- | --- |
| `cargo test --workspace --locked --offline` | Pass: 3 protocol tests; 0 tests in each binary | Existing serialization checks pass |
| `python3.15 scripts/smoke_test.py` with temporary target directory | Pass | Documented root/path forwarding, binary bodies, registration/conflict, 404, 502, and ordinary disconnect cleanup work |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | Pass | No findings from the current default Clippy lint set |
| `cargo fmt --all -- --check` | Fail | Formatting differences in the two binary source files; no formatting changes applied |
| `cargo audit --deny warnings` using cargo-audit 0.22.2 and a fresh temporary cache/database | Pass: 0 vulnerabilities, no warnings | No matching current RustSec advisories or denied audit warnings in this lockfile |
| Targeted security/lifecycle probes | Findings F1, F2, F4–F7, F9, F10 reproduced | The normal test suite does not exercise these cases |
| Eight-request latency probe | Direct 0.107 s; tunnel 0.851 s | Confirms per-tunnel serialization for a controlled 100 ms handler |

The audit inspected **153 lockfile packages**, including the three workspace packages, against **1,403 advisories**. Database commit: `965bf9ad083b58e6340d65829d85217b18be9290`, updated **3 November 2026 at 21:34:28 CET** and fetched during this review. The result is a dated dependency check, not proof of application security. [RustSec](https://rustsec.org/advisories/) covers published crate advisories; native TLS/system libraries, nginx, VM patching, and deployment hardening were not audited here.

All 150 external packages in the lockfile use crates.io registry sources with checksums. No apparent credentials were found in the tracked files examined, but this was not a Git-history secret scan. No remote workflow run or production health claim is implied by the local checks.

**Existing strengths and verification gaps.**

The loopback server bind reduces direct exposure, the client defaults to `wss://`, duplicate claims are checked and inserted under one lock, and each connection has its own pending-response map. Another registered tunnel cannot resolve a victim's request merely by guessing its UUID. The code has no handwritten `unsafe` blocks or request-triggered shell execution, and one Hyper client is reused rather than recreated per request. These are useful foundations.

The [CI workflow](/Users/andreas/programming/hobby/tunnel/.github/workflows/ci.yml:8) uses read-only repository permissions, disables persistent checkout credentials, bounds job duration, and runs its audit independently. It has no VM access or deployment step. The smoke harness uses loopback explicitly, refuses an occupied server port, and cleans up its children. The [Makefile](/Users/andreas/programming/hobby/tunnel/Makefile:3) correctly serializes Cargo recipes sharing the target directory.

The three protocol tests and one sequential small-body smoke scenario leave almost all failure-lifecycle and resource behavior untested. The smoke helper's two-second request timeout also cannot establish the server's 30-second timeout behavior without a different test setting. Prioritize regression coverage for the confirmed findings rather than adding more happy-path serialization tests. Useful cases are fixed-destination enforcement, expiry before execution, registration reset/reclaim, HTTP cancellation, in-flight disconnect, bounded overload, size boundaries, repeated/hop-by-hop headers, and malformed response metadata. Idle registration and missed-pong tests should accompany any liveness changes.

For supply-chain hygiene, the workflow still uses mutable major-version action tags ([line 26](/Users/andreas/programming/hobby/tunnel/.github/workflows/ci.yml:26), [line 31](/Users/andreas/programming/hobby/tunnel/.github/workflows/ci.yml:31), [line 59](/Users/andreas/programming/hobby/tunnel/.github/workflows/ci.yml:59)). Pin reviewed full commit SHAs, as recommended by [GitHub's secure-use guidance](https://docs.github.com/en/actions/reference/security/secure-use). A versioned Rust toolchain would improve reproducibility beyond the lockfile. The audit runs on pushes, pull requests, and manual dispatch only; an optional scheduled audit would surface new advisories while the repository is dormant. None of these observations indicates a compromised dependency or workflow, and no schedules or configuration changes were made.

**Resolved findings**

*Once an issue has been addressed, mark it here so future agents can know what's done and what remains.*

- **F1 — resolved locally, 4 November 2026.** The [client](client/src/main.rs) now validates origin-form targets independently and builds the outbound URI from a fixed `http` scheme, fixed `localhost:PORT` authority, and the validated path/query. Unsupported forms and malformed protocol targets return HTTP 400 before opening an HTTP connection. The [server](server/src/main.rs) also rejects authority-form, absolute-form, and `*` targets before tunnel lookup, body collection, or enqueueing. Legitimate `@`, repeated/leading slashes, encoded characters, and query strings are preserved.
  - Regression coverage: [real-client/mock-WebSocket test](client/tests/request_targets.rs) exercises 14 rejected targets and six valid targets with two distinct loopback destinations, checks that rejected targets open no HTTP connection, and verifies the raw outbound target and Host for valid requests. The [smoke test](scripts/smoke_test.py) checks unsupported HTTP targets both before and after registration, plus valid paths containing `@` and `//`.
  - Verification passed: `cargo test --workspace --locked` (four tests), `python3.15 scripts/smoke_test.py`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `git diff --check`. `cargo fmt --all -- --check` still reports the pre-existing formatting differences in the binary source files; no unrelated reformatting was included. No dependency, VM, or deployment changes were made. Both binaries must be rebuilt and updated for both validation layers to be deployed; updating the client is essential to enforce its destination boundary independently.
- F4 Done (5 November 2026): eight concurrent client workers with immediate 503 on overload, a shared 30-second forwarding deadline, expiry checks before socket/local dispatch, and cancellation on timeout or tunnel disconnect. Protocol v2 rejects older peers; both binaries must be updated and their clocks reasonably synchronized. Cancellation cannot undo already-delivered application side effects. Verified with 12 workspace tests, Clippy, and the real-binary smoke test covering concurrent requests, 30-second header/body stalls and recovery.
