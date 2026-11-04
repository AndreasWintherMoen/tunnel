# Tunnel Implementation Plan

> Historical design from the initial implementation. The CLI, WebSocket endpoint,
> and some behavior below have changed. Use [README.md](README.md) and the code for
> current behavior. The future enhancements below are ideas, not an agreed roadmap.

## Overview
Custom HTTP tunnel service (ngrok alternative) in Rust for forwarding webhooks to local development servers.

**Domain**: `*.tunnel.winthermoen.no` (e.g., `slack-webhook.tunnel.winthermoen.no`)

## Architecture Flow

1. Developer runs client CLI: `tunnel-client --subdomain slack-webhook --port 3000`
2. Client connects via WebSocket to server on VM (via nginx → localhost:2999)
3. Client claims the subdomain "slack-webhook"
4. Incoming webhook to `https://slack-webhook.tunnel.winthermoen.no`:
   - nginx (443) → server (2999)
   - Server forwards HTTP request through WebSocket to client
   - Client forwards to `localhost:3000` (dev server)
   - Response flows back through the tunnel

## Project Structure

```
tunnel/
├── Cargo.toml                 # Workspace root
├── protocol/                  # Shared library
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs            # Message types, constants
├── server/                    # Server binary (runs on VM)
│   ├── Cargo.toml
│   └── src/
│       └── main.rs
└── client/                    # Client binary (runs locally)
    ├── Cargo.toml
    └── src/
        └── main.rs
```

## Protocol Design

### WebSocket Message Types

**Client → Server:**
- `Register { subdomain: String }` - Claim a subdomain
- `HttpResponse { request_id: String, status: u16, headers: HashMap<String, String>, body: Vec<u8> }` - Response to forwarded request

**Server → Client:**
- `RegisterResponse { success: bool, error: Option<String> }` - Registration result (409 if subdomain taken)
- `HttpRequest { request_id: String, method: String, uri: String, headers: HashMap<String, String>, body: Vec<u8> }` - Forwarded HTTP request

### Request ID
- Each HTTP request gets a unique ID (UUID) to match requests with responses
- Allows multiple concurrent requests through the same WebSocket connection

## Server Architecture (`server/`)

### Configuration
- **Listen on**: `localhost:2999` (nginx proxies to this)
- **Nginx config**: Already set up to forward `*.tunnel.winthermoen.no` → `localhost:2999`

### Endpoints
1. `GET /tunnel` - WebSocket upgrade endpoint for client connections
2. `ANY /*` - Catch-all for incoming HTTP requests to forward

### State Management
- `HashMap<String, WebSocketSender>` mapping subdomain → client connection
- Wrapped in `Arc<RwLock<>>` for concurrent access
- Clean up on client disconnect

### Request Handling Flow
1. Extract subdomain from `Host` header (e.g., `slack-webhook.tunnel.winthermoen.no` → `slack-webhook`)
2. Look up client connection for subdomain
3. Generate unique request ID (UUID)
4. Serialize HTTP request and send via WebSocket
5. Wait for response with **30 second timeout**
6. Deserialize response and return to original caller

### Error Responses
- No connected client for subdomain → **404 Not Found**
- Subdomain already claimed → **409 Conflict**
- Client disconnects during request → **500 Internal Server Error**
- Request timeout (30s) → **504 Gateway Timeout**

## Client Architecture (`client/`)

### CLI Interface
```bash
tunnel-client --subdomain <NAME> --port <PORT> [--server <URL>]
```

**Arguments:**
- `--subdomain`: Subdomain to claim (e.g., `slack-webhook`)
- `--port`: Local port to forward requests to (e.g., `3000`)
- `--server`: (Optional) Server WebSocket URL. Default: `wss://tunnel.winthermoen.no/tunnel`

### Client Flow
1. Connect to server WebSocket endpoint
2. Send `Register { subdomain }` message
3. Handle `RegisterResponse`:
   - If success: Start listening for requests
   - If error (409): Print error and exit
4. Main loop:
   - Receive `HttpRequest` from server
   - Forward to `localhost:PORT` using HTTP client
   - Send `HttpResponse` back through WebSocket

### Local HTTP Forwarding
- Use HTTP client (reqwest/hyper) to forward requests to `localhost:PORT`
- Preserve method, URI path, headers, and body
- Capture response and serialize back to server

## Key Dependencies

### All Packages
- `serde` + `serde_json` - Serialization/deserialization
- `tokio` - Async runtime

### Server (`server/`)
- `axum` - Web framework with WebSocket support
- `tokio-tungstenite` - WebSocket implementation
- `tower-http` - HTTP middleware (CORS, etc.)
- `uuid` - Request ID generation

### Client (`client/`)
- `tokio-tungstenite` - WebSocket client
- `hyper` or `reqwest` - HTTP client for forwarding
- `clap` - CLI argument parsing

### Protocol (`protocol/`)
- `serde` - Derive serialization traits

## Implementation Phases

### Phase 1: Protocol Library
- Define message enums and structs
- Implement serialization/deserialization
- Define constants (timeout, etc.)

### Phase 2: Server
- Set up axum web server
- Implement WebSocket handler for client connections
- Implement subdomain registry with conflict detection
- Implement HTTP request forwarding with timeout
- Error handling for all edge cases

### Phase 3: Client
- Set up CLI with clap
- Implement WebSocket connection to server
- Implement registration flow
- Implement HTTP forwarding to localhost
- Error handling and graceful shutdown

### Phase 4: Testing
- Manual testing with real webhooks
- Test error scenarios (timeouts, disconnects, conflicts)
- Test concurrent requests

## Future Enhancements (Not in Initial Scope)
- Web interface for subdomain management
- Authentication system
- Request logging/monitoring
- Support for WebSocket proxying
- Multiple tunnels per client
- Persistent subdomain reservations
