# AGENTS.md

This file provides guidance for AI agents (like Claude Code) working on this project.

## Project Overview

**Tunnel** is a custom HTTP tunneling service (ngrok alternative) written in Rust. It forwards incoming webhooks from `*.tunnel.winthermoen.no` to local development servers.

**Full details**: See `implementation-plan.md` for complete architecture and implementation plan.

## Quick Architecture

```
Webhook → nginx (VM) → Server (Rust) → [WebSocket] → Client (Rust) → localhost:PORT
```

- **Server**: Runs on cloud VM, receives webhooks, forwards via WebSocket
- **Client**: CLI tool on local machine, forwards to localhost
- **Protocol**: Shared message types for WebSocket communication

## Project Structure

```
tunnel/
├── protocol/       # Shared library (message types, constants)
├── server/         # Server binary (runs on VM)
└── client/         # Client CLI binary (runs locally)
```

This is a Cargo workspace with three packages.

## Key Concepts

### Subdomain Routing
- Client claims a subdomain (e.g., `slack-webhook`)
- Server maintains `HashMap<subdomain, WebSocketSender>`
- Incoming requests extracted from `Host` header → routed to appropriate client

### Request/Response Flow
- Server generates unique `request_id` (UUID) for each HTTP request
- Request serialized and sent via WebSocket to client
- Client forwards to `localhost:PORT`, sends response back
- Server matches response via `request_id`, returns to original caller

### WebSocket Protocol
Message types defined in `protocol/src/lib.rs`:
- `Register` / `RegisterResponse` - Subdomain claiming
- `HttpRequest` / `HttpResponse` - Request/response forwarding

## Important Details

- **Port**: Server listens on `localhost:2999` (nginx proxies to it)
- **Timeout**: 30 seconds for client to respond
- **Error codes**:
  - 404: No client connected for subdomain
  - 409: Subdomain already claimed
  - 500: Client disconnected during request
  - 504: Timeout
- **No authentication**: Security through obscure subdomain names

## Development Notes

- Uses **Tokio** async runtime
- Server uses **axum** web framework
- Client uses **clap** for CLI parsing
- All WebSocket messages are JSON-encoded (serde)

## Testing

The server is deployed on the user's VM at `tunnel.winthermoen.no`. nginx is already configured to forward `*.tunnel.winthermoen.no` → `localhost:2999`.

To test locally:
1. Build server: `cargo build --bin server`
2. Build client: `cargo build --bin client`
3. Run server on VM
4. Run client: `./client --subdomain test --port 3000`
5. Send request to `https://test.tunnel.winthermoen.no`

## Future Plans

Not yet implemented:
- Web interface for subdomain management
- Authentication system
- Request logging/monitoring
