# Tunnel - HTTP Tunnel Service

A custom HTTP tunneling service (ngrok alternative) written in Rust. Forwards incoming webhooks from `*.tunnel.winthermoen.no` to local development servers.

## Architecture

```
Webhook → nginx (VM) → Server (Rust) → [WebSocket] → Client (Rust) → localhost:PORT
```

- **Server**: Runs on cloud VM, receives webhooks, forwards via WebSocket
- **Client**: CLI tool on local machine, forwards to localhost
- **Protocol**: Shared message types for WebSocket communication

## Building

```bash
# Build all packages
cargo build --release

# Or build individually
cargo build --release --bin tunnel-server
cargo build --release --bin tunnel-client
```

Binaries will be in `target/release/`:
- `tunnel-server` - Server binary for your VM
- `tunnel-client` - Client CLI for local machine

## Usage

### 1. Run the Server (on your VM)

```bash
./tunnel-server
```

The server will listen on `localhost:2999`. Make sure nginx is configured to forward `*.tunnel.winthermoen.no` to this port.

### 2. Run the Client (on your local machine)

```bash
./tunnel-client --subdomain slack-webhook --port 3000
```

**Arguments:**
- `--subdomain` / `-s`: Subdomain to claim (e.g., `slack-webhook`)
- `--port` / `-p`: Local port to forward requests to (e.g., `3000`)
- `--server` / `-s`: (Optional) Server WebSocket URL. Default: `ws://localhost:2999/tunnel`

For production, use:
```bash
./tunnel-client --subdomain slack-webhook --port 3000 --server wss://tunnel.winthermoen.no/tunnel
```

### 3. Test the Tunnel

Once the client is connected, you can send requests to:
```
https://slack-webhook.tunnel.winthermoen.no
```

These will be forwarded to `localhost:3000` on your local machine.

## Development

### Project Structure

```
tunnel/
├── protocol/       # Shared library (message types, constants)
├── server/         # Server binary (runs on VM)
└── client/         # Client CLI binary (runs locally)
```

### Running Tests

```bash
cargo test --all
```

### Logging

Set the `RUST_LOG` environment variable for debug logging:

```bash
# Server
RUST_LOG=server=debug ./tunnel-server

# Client
RUST_LOG=client=debug ./tunnel-client --subdomain test --port 3000
```

## Error Codes

- **404**: No client connected for subdomain
- **409**: Subdomain already claimed by another client
- **500**: Client disconnected during request processing
- **502**: Failed to connect to localhost (client-side error)
- **504**: Request timeout (30 seconds)

## nginx Configuration

Your nginx should already be configured, but for reference:

```nginx
server {
    listen 443 ssl http2;
    server_name *.tunnel.winthermoen.no;

    location / {
        proxy_pass http://localhost:2999;
        include /etc/nginx/proxy_params;
        proxy_redirect off;

        # WebSocket support
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";

        proxy_read_timeout 86400;
        proxy_send_timeout 86400;
    }

    ssl_certificate /etc/letsencrypt/live/tunnel.winthermoen.no/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/tunnel.winthermoen.no/privkey.pem;
}
```

## Future Enhancements

- Web interface for subdomain management
- Authentication system
- Request logging/monitoring
- Support for WebSocket proxying through the tunnel
- Multiple tunnels per client
- Persistent subdomain reservations

## Troubleshooting

### Client can't connect to server

1. Check if the server is running
2. Verify network connectivity
3. Check if nginx is properly forwarding to port 2999

### Subdomain conflict (409)

Another client is already using that subdomain. Choose a different subdomain or disconnect the other client.

### Request timeout (504)

Your local server took longer than 30 seconds to respond. Check if:
- Your local server is running on the correct port
- Your local server is responding to requests
- Your application logic is completing in reasonable time

### Connection drops

Check network stability. The WebSocket connection needs to remain active for the tunnel to work.
