use axum::{
    extract::{
        ws::{Message, WebSocket},
        ConnectInfo, FromRequestParts, Request, State, WebSocketUpgrade,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Router,
};
use futures_util::{Sink, SinkExt, StreamExt};
use protocol::{
    unix_time_millis, ClientMessage, ServerMessage, PROTOCOL_VERSION, REQUEST_TIMEOUT_SECS,
};
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot, RwLock};
use tokio::time::{timeout_at, Instant};
use tower::ServiceExt;
use tracing::{debug, error, info, warn};

mod website;

#[cfg(test)]
mod tests;

/// Application state shared across handlers
#[derive(Clone)]
struct AppState {
    /// Map of subdomain -> channel to send requests to client
    clients: Arc<RwLock<HashMap<String, ClientConnection>>>,
    /// Routes served by the base domain, independent of connected tunnel clients.
    website: Router,
}

/// Represents a connected client
struct ClientConnection {
    /// Channel to send messages to the client's WebSocket handler
    tx: mpsc::UnboundedSender<SocketMessage>,
    /// Map of request_id -> response channel for pending requests
    pending_requests: Arc<RwLock<HashMap<String, oneshot::Sender<ClientMessage>>>>,
}

/// Keep the monotonic deadline attached until the socket actually sends the request.
#[derive(Debug)]
enum SocketMessage {
    Protocol {
        message: ServerMessage,
        deadline: Option<Instant>,
    },
    Control(Message),
}

async fn write_messages<S: Sink<Message> + Unpin>(
    mut socket: S,
    mut messages: mpsc::UnboundedReceiver<SocketMessage>,
) {
    while let Some(outgoing) = messages.recv().await {
        let (message, deadline) = match outgoing {
            SocketMessage::Protocol { message, deadline } => {
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    continue;
                }
                (
                    Message::Text(serde_json::to_string(&message).unwrap()),
                    deadline,
                )
            }
            SocketMessage::Control(message) => (message, None),
        };
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                continue;
            }
            // If a write expires mid-frame, close the connection rather than
            // reusing a sink that may still contain part of that stale frame.
            if !matches!(timeout_at(deadline, socket.send(message)).await, Ok(Ok(()))) {
                break;
            }
        } else if socket.send(message).await.is_err() {
            break;
        }
    }
}

#[tokio::main]
async fn main() {
    let started_at = time::OffsetDateTime::now_utc();

    // Initialize tracing
    // Default to info level for release builds, debug for dev builds
    let default_filter = if cfg!(debug_assertions) {
        "info,tower_http=info"
    } else {
        "info,tower_http=warn"
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| default_filter.into()),
        )
        .init();

    let state = AppState {
        clients: Arc::new(RwLock::new(HashMap::new())),
        website: website::router(started_at),
    };

    let app = Router::new()
        .route("/", any(root_handler))
        .fallback(any(http_handler))
        .with_state(state)
        .layer(tower_http::trace::TraceLayer::new_for_http());

    let addr = SocketAddr::from(([127, 0, 0, 1], 2999));
    info!("🚀 Tunnel server starting on {}", addr);
    info!("Ready to accept client connections");

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap();
}

/// Accept tunnel WebSocket connections and forward ordinary HTTP at the same path.
async fn root_handler(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let (mut parts, body) = request.into_parts();

    if parts
        .headers
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
    {
        // Keep malformed WebSocket handshakes as errors rather than forwarding them.
        return match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
            Ok(ws) => {
                info!("Client connecting from {}", addr);
                ws.on_upgrade(move |socket| handle_socket(socket, state, addr))
            }
            Err(rejection) => rejection.into_response(),
        };
    }

    http_handler(State(state), Request::from_parts(parts, body)).await
}

/// Handle a WebSocket connection
async fn handle_socket(socket: WebSocket, state: AppState, addr: SocketAddr) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    // Wait for registration message
    let (subdomain, pending_requests, ws_msg_tx, mut writer, heartbeat) = match ws_rx.next().await {
        Some(Ok(Message::Text(text))) => match serde_json::from_str::<ClientMessage>(&text) {
            Ok(ClientMessage::Register {
                subdomain,
                protocol_version,
            }) => {
                if protocol_version != PROTOCOL_VERSION {
                    let response = ServerMessage::RegisterResponse {
                        success: false,
                        error: Some(
                            "Incompatible tunnel protocol; update both server and client"
                                .to_string(),
                        ),
                        protocol_version: PROTOCOL_VERSION,
                    };
                    let _ = ws_tx
                        .send(Message::Text(serde_json::to_string(&response).unwrap()))
                        .await;
                    return;
                }
                info!("Client {} requesting subdomain: {}", addr, subdomain);

                // Check if subdomain is already taken
                let mut clients = state.clients.write().await;
                if clients.contains_key(&subdomain) {
                    drop(clients);
                    info!(
                        "❌ Client {} failed to connect: subdomain '{}' already taken",
                        addr, subdomain
                    );
                    let response = ServerMessage::RegisterResponse {
                        success: false,
                        error: Some("Subdomain already taken".to_string()),
                        protocol_version: PROTOCOL_VERSION,
                    };
                    let _ = ws_tx
                        .send(Message::Text(serde_json::to_string(&response).unwrap()))
                        .await;
                    return;
                }

                // Register the client
                let (tx, rx) = mpsc::unbounded_channel();
                let pending_requests = Arc::new(RwLock::new(HashMap::new()));
                clients.insert(
                    subdomain.clone(),
                    ClientConnection {
                        tx: tx.clone(),
                        pending_requests: pending_requests.clone(),
                    },
                );
                drop(clients);

                // Send success response
                let response = ServerMessage::RegisterResponse {
                    success: true,
                    error: None,
                    protocol_version: PROTOCOL_VERSION,
                };
                if ws_tx
                    .send(Message::Text(serde_json::to_string(&response).unwrap()))
                    .await
                    .is_err()
                {
                    info!(
                        "❌ Client {} failed to connect: failed to send registration response",
                        addr
                    );
                    state.clients.write().await.remove(&subdomain);
                    return;
                }

                info!(
                    "✅ Client {} successfully connected with subdomain: {}",
                    addr, subdomain
                );

                // One queue preserves request/cancellation order and retains
                // deadline metadata through serialization and socket writes.
                let ws_msg_tx = tx;
                let writer = tokio::spawn(write_messages(ws_tx, rx));

                // Spawn heartbeat task - send ping every 25 seconds to check if client is alive
                let ws_msg_tx_heartbeat = ws_msg_tx.clone();
                let heartbeat = tokio::spawn(async move {
                    let mut interval = tokio::time::interval(Duration::from_secs(25));
                    loop {
                        interval.tick().await;
                        if ws_msg_tx_heartbeat
                            .send(SocketMessage::Control(Message::Ping(vec![])))
                            .is_err()
                        {
                            // Channel closed, connection is dead
                            break;
                        }
                    }
                });

                // Store ws_msg_tx for sending pongs in response to client pings (if any)
                (subdomain, pending_requests, ws_msg_tx, writer, heartbeat)
            }
            Ok(_) => {
                info!("❌ Client {} failed to connect: expected Register message, got unexpected message type", addr);
                return;
            }
            Err(e) => {
                info!(
                    "❌ Client {} failed to connect: failed to parse registration message: {}",
                    addr, e
                );
                return;
            }
        },
        Some(Ok(Message::Binary(_))) => {
            info!(
                "❌ Client {} failed to connect: received binary message instead of registration",
                addr
            );
            return;
        }
        Some(Ok(Message::Ping(_))) => {
            // Ping messages are handled automatically by the WebSocket implementation
            // We shouldn't receive them during registration, but if we do, treat as error
            info!(
                "❌ Client {} failed to connect: received ping message during registration",
                addr
            );
            return;
        }
        Some(Ok(Message::Pong(_))) => {
            // Pong messages are handled automatically by the WebSocket implementation
            // We shouldn't receive them during registration, but if we do, treat as error
            info!(
                "❌ Client {} failed to connect: received pong message during registration",
                addr
            );
            return;
        }
        Some(Ok(Message::Close(_))) => {
            info!(
                "❌ Client {} failed to connect: connection closed before registration message",
                addr
            );
            return;
        }
        Some(Err(e)) => {
            info!("❌ Client {} failed to connect: WebSocket error receiving registration message: {}", addr, e);
            return;
        }
        None => {
            info!(
                "❌ Client {} failed to connect: connection closed before registration message",
                addr
            );
            return;
        }
    };

    // Handle incoming messages from client
    let mut writer_finished = false;
    loop {
        let result = tokio::select! {
            _ = &mut writer => {
                writer_finished = true;
                break;
            }
            result = ws_rx.next() => {
                let Some(result) = result else { break };
                result
            }
        };
        match result {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<ClientMessage>(&text) {
                    Ok(ClientMessage::HttpResponse { request_id, .. }) => {
                        // Find pending request and send response
                        let mut pending = pending_requests.write().await;
                        if let Some(response_tx) = pending.remove(&request_id) {
                            let _ = response_tx
                                .send(serde_json::from_str::<ClientMessage>(&text).unwrap());
                        } else {
                            warn!("Received response for unknown request: {}", request_id);
                        }
                    }
                    Ok(_) => {
                        warn!("Unexpected message type from client");
                    }
                    Err(e) => {
                        error!("Failed to parse message: {}", e);
                    }
                }
            }
            Ok(Message::Ping(data)) => {
                // Client sent a ping - respond with pong (unusual, but handle it)
                if ws_msg_tx
                    .send(SocketMessage::Control(Message::Pong(data)))
                    .is_err()
                {
                    break;
                }
            }
            Ok(Message::Pong(_)) => {
                // Pong response from client to our ping - connection is alive
                // This confirms the client is still connected
            }
            Ok(Message::Close(_)) => {
                info!("Client {} closed connection", addr);
                break;
            }
            Err(e) => {
                error!("WebSocket error: {}", e);
                break;
            }
            _ => {}
        }
    }

    // Clean up on disconnect
    info!(
        "Client {} disconnected, cleaning up subdomain: {}",
        addr, subdomain
    );
    state.clients.write().await.remove(&subdomain);
    pending_requests.write().await.clear();
    heartbeat.abort();
    writer.abort();
    let _ = heartbeat.await;
    if !writer_finished {
        let _ = writer.await;
    }
}

/// Serve the base-domain website or forward requests to tunnel clients.
async fn http_handler(State(state): State<AppState>, request: Request) -> Response {
    // This tunnel supports origin-form targets only, not proxy or CONNECT targets.
    // Check before reading the body or queueing work for a client.
    let uri = request.uri();
    if uri.scheme().is_some() || uri.authority().is_some() || !uri.path().starts_with('/') {
        return (
            StatusCode::BAD_REQUEST,
            "Invalid request target: expected an origin-form path and query",
        )
            .into_response();
    }

    let host = match request.headers().get(header::HOST) {
        Some(host) => host.to_str().unwrap_or(""),
        None => {
            return (StatusCode::BAD_REQUEST, "Missing Host header").into_response();
        }
    };

    // Only the base domain serves website routes. App paths, including /ping,
    // belong to their local apps. Router's error type is Infallible.
    if website::matches_host(host) {
        return state.website.oneshot(request).await.unwrap();
    }

    // Extract subdomain (e.g., "slack-webhook" from "slack-webhook.tunnel.winthermoen.no")
    let subdomain = match host.split('.').next() {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => {
            return (StatusCode::BAD_REQUEST, "Invalid subdomain").into_response();
        }
    };

    debug!(
        "Forwarding {} {} to subdomain: {}",
        request.method(),
        uri,
        subdomain
    );

    // Find client for subdomain
    let clients = state.clients.read().await;
    let (client_tx, pending_requests) = match clients.get(&subdomain) {
        Some(client) => (client.tx.clone(), client.pending_requests.clone()),
        None => {
            warn!("No client connected for subdomain: {}", subdomain);
            return (
                StatusCode::NOT_FOUND,
                "No tunnel connected for this subdomain",
            )
                .into_response();
        }
    };
    drop(clients);

    let (parts, body) = request.into_parts();

    // Read body
    let body_bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes.to_vec(),
        Err(e) => {
            error!("Failed to read request body: {}", e);
            return (StatusCode::BAD_REQUEST, "Failed to read body").into_response();
        }
    };

    // Convert headers to HashMap
    let headers_map: HashMap<String, String> = parts
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();

    // Generate request ID
    let request_id = uuid::Uuid::new_v4().to_string();

    // Create channel to receive response
    let (response_tx, response_rx) = oneshot::channel();

    // Capture the budget before any queue/lock wait. Upload collection above is
    // outside the forwarding budget, as it was before deadline propagation.
    let expires_at_unix_ms = unix_time_millis() + REQUEST_TIMEOUT_SECS * 1000;
    let deadline = Instant::now() + Duration::from_secs(REQUEST_TIMEOUT_SECS);

    // Store pending request
    pending_requests
        .write()
        .await
        .insert(request_id.clone(), response_tx);

    // Send request to client
    let request = ServerMessage::HttpRequest {
        request_id: request_id.clone(),
        expires_at_unix_ms,
        method: parts.method.to_string(),
        uri: parts.uri.to_string(),
        headers: headers_map,
        body: body_bytes,
    };

    if client_tx
        .send(SocketMessage::Protocol {
            message: request,
            deadline: Some(deadline),
        })
        .is_err()
    {
        error!("Failed to send request to client");
        // Clean up pending request
        pending_requests.write().await.remove(&request_id);
        return (StatusCode::INTERNAL_SERVER_ERROR, "Client disconnected").into_response();
    }

    // Give expiry priority if a response/disconnect becomes ready at the same
    // time (for example, when the socket writer reaches this same deadline).
    let result = tokio::select! {
        biased;
        _ = tokio::time::sleep_until(deadline) => None,
        response = response_rx => Some(response),
    };
    let response = match result {
        Some(Ok(ClientMessage::HttpResponse {
            status,
            headers,
            body,
            ..
        })) => {
            // Build response
            let mut response_builder = Response::builder().status(status);
            for (key, value) in headers {
                response_builder = response_builder.header(key, value);
            }
            response_builder.body(axum::body::Body::from(body)).unwrap()
        }
        Some(Ok(_)) => {
            error!("Unexpected response type from client");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Invalid response from client",
            )
                .into_response()
        }
        Some(Err(_)) => {
            error!("Client disconnected while processing request");
            (StatusCode::INTERNAL_SERVER_ERROR, "Client disconnected").into_response()
        }
        None => {
            warn!("Request timeout for request: {}", request_id);
            // Clean up pending request
            pending_requests.write().await.remove(&request_id);
            let _ = client_tx.send(SocketMessage::Protocol {
                message: ServerMessage::CancelRequest { request_id },
                deadline: None,
            });
            (StatusCode::GATEWAY_TIMEOUT, "Request timeout").into_response()
        }
    };

    response
}
