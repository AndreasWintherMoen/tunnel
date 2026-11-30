use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::Request;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use protocol::{
    remaining_request_time, ClientMessage, ServerMessage, HEARTBEAT_TIMEOUT,
    MAX_IN_FLIGHT_REQUESTS, PROTOCOL_VERSION,
};
use rand::Rng;
use std::{collections::HashMap, process::ExitCode};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{timeout_at, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::{error, info, warn};

/// Wrap text in OSC 8 escape sequences to make it a clickable link in supported terminals.
/// Uses ST terminator (ESC \) per the standard; works in iTerm2, VS Code, etc.
/// Note: macOS Terminal.app does not support OSC 8.
fn link(url: &str, text: &str) -> String {
    format!("\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\", url, text)
}

fn random_subdomain() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    rand::thread_rng()
        .sample_iter(rand::distributions::Slice::new(CHARS).unwrap())
        .take(8)
        .map(|&c| char::from(c))
        .collect()
}

#[derive(Parser, Debug)]
#[command(
    name = "tunnel",
    display_name = "tunnel",
    version = format!("{} (commit {}, protocol {})", env!("CARGO_PKG_VERSION"), protocol::BUILD_REVISION, PROTOCOL_VERSION),
    disable_version_flag = true,
    arg(clap::Arg::new("version")
        .short('v')
        .long("version")
        .action(clap::ArgAction::Version)
        .help("Print the version, Git commit, and wire protocol version"))
)]
#[command(about = "HTTP tunnel client - forwards requests to localhost", long_about = None)]
struct Args {
    /// Local port to forward requests to
    port: u16,

    /// Subdomain to claim (default: random 8-character ID)
    subdomain: Option<String>,

    /// Server URL
    #[arg(short, long, default_value = "tunnel.winthermoen.no")]
    server: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tunnel_client=info".into()),
        )
        .init();

    let args = Args::parse();
    let subdomain = args.subdomain.unwrap_or_else(random_subdomain);
    let server_url = if args.server.starts_with("ws://") || args.server.starts_with("wss://") {
        args.server.clone()
    } else {
        format!("wss://{}", args.server)
    };

    info!("Connecting to tunnel server: {}", server_url);
    info!("Subdomain: {}", subdomain);
    info!("Local port: {}", args.port);

    // Connect to server
    let (ws_stream, _) = match connect_async(&server_url).await {
        Ok(conn) => conn,
        Err(e) => {
            error!("Failed to connect to server: {}", e);
            std::process::exit(1);
        }
    };

    info!("Connected to server");

    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    // Send registration message (before setting up channel, use ws_tx directly)
    let register_msg = ClientMessage::Register {
        subdomain: subdomain.clone(),
        protocol_version: PROTOCOL_VERSION,
    };
    let register_json = serde_json::to_string(&register_msg).unwrap();

    if let Err(e) = ws_tx.send(Message::Text(register_json)).await {
        error!("Failed to send registration: {}", e);
        std::process::exit(1);
    }

    // Wait for registration response
    match ws_rx.next().await {
        Some(Ok(Message::Text(text))) => {
            match serde_json::from_str::<ServerMessage>(&text) {
                Ok(ServerMessage::RegisterResponse {
                    success,
                    error,
                    protocol_version,
                }) => {
                    if protocol_version != PROTOCOL_VERSION {
                        error!("Incompatible tunnel protocol; update both server and client");
                        std::process::exit(1);
                    }
                    if success {
                        info!("Successfully registered subdomain: {}", subdomain);
                        let tunnel_url = format!("https://{}.tunnel.winthermoen.no", subdomain);
                        let local_url = format!("http://localhost:{}", args.port);
                        // Use println! so OSC 8 link escape sequences reach the terminal unmodified
                        println!(
                            "Tunnel active: {} -> {}",
                            link(&tunnel_url, &tunnel_url),
                            link(&local_url, &local_url)
                        );
                    } else {
                        error!(
                            "Failed to register subdomain: {}",
                            error.unwrap_or_default()
                        );
                        std::process::exit(1);
                    }
                }
                Ok(_) => {
                    error!("Unexpected response from server");
                    std::process::exit(1);
                }
                Err(e) => {
                    error!("Failed to parse registration response: {}", e);
                    std::process::exit(1);
                }
            }
        }
        _ => {
            error!("Failed to receive registration response");
            std::process::exit(1);
        }
    }

    // Create HTTP client
    let http_client = Client::builder(TokioExecutor::new()).build_http();

    // Create a channel for WebSocket messages (for sending data)
    let (ws_msg_tx, mut ws_msg_rx) = mpsc::unbounded_channel::<Message>();

    // Spawn task to forward messages from channel to WebSocket
    let mut writer = tokio::spawn(async move {
        while let Some(msg) = ws_msg_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    // Workers belong to this connection. Never wait for capacity in the receive
    // loop: doing so would block cancellation and heartbeat handling again.
    let mut workers = JoinSet::new();
    let mut active: HashMap<String, AbortHandle> = HashMap::new();
    let mut writer_finished = false;
    let mut exit_code = ExitCode::SUCCESS;
    let relay_idle = tokio::time::sleep(HEARTBEAT_TIMEOUT);
    tokio::pin!(relay_idle);
    loop {
        let result = tokio::select! {
            biased;
            _ = &mut relay_idle => {
                error!("Heartbeat timeout for {subdomain}: no relay traffic for {} seconds", HEARTBEAT_TIMEOUT.as_secs());
                exit_code = ExitCode::FAILURE;
                break;
            }
            _ = &mut writer => {
                writer_finished = true;
                error!("WebSocket writer stopped");
                break;
            }
            completed = workers.join_next(), if !workers.is_empty() => {
                match completed.unwrap() {
                    Ok((request_id, response)) => {
                        active.remove(&request_id);
                        if send_response(&ws_msg_tx, response).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        active.retain(|_, handle| handle.id() != error.id());
                        if !error.is_cancelled() {
                            error!("Request worker failed: {}", error);
                            break;
                        }
                    }
                }
                continue;
            }
            result = ws_rx.next() => {
                let Some(result) = result else { break };
                relay_idle.as_mut().reset(Instant::now() + HEARTBEAT_TIMEOUT);
                result
            }
        };
        match result {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<ServerMessage>(&text) {
                    Ok(ServerMessage::HttpRequest {
                        request_id,
                        expires_at_unix_ms,
                        method,
                        uri,
                        headers,
                        body,
                    }) => {
                        info!("Received request: {} {}", method, uri);

                        if active.contains_key(&request_id) {
                            error!("Duplicate active request ID: {}", request_id);
                            break;
                        }
                        let received_at = Instant::now();
                        let remaining = remaining_request_time(expires_at_unix_ms);
                        let rejection = if remaining.is_zero() {
                            Some(error_response(&request_id, 504, "Request timeout"))
                        } else if workers.len() >= MAX_IN_FLIGHT_REQUESTS {
                            Some(error_response(&request_id, 503, "Tunnel is busy"))
                        } else {
                            None
                        };
                        if let Some(response) = rejection {
                            if send_response(&ws_msg_tx, response).is_err() {
                                break;
                            }
                            continue;
                        }

                        let deadline = received_at + remaining;
                        let client = http_client.clone();
                        let worker_id = request_id.clone();
                        let port = args.port;
                        let request = LocalRequest {
                            request_id: request_id.clone(),
                            method,
                            uri,
                            headers,
                            body,
                        };
                        let handle = workers.spawn(async move {
                            // A spawned task may first be polled after its expiry.
                            let response = if Instant::now() >= deadline {
                                error_response(&worker_id, 504, "Request timeout")
                            } else {
                                let result = timeout_at(
                                    deadline,
                                    forward_request(&client, port, request, deadline),
                                )
                                .await;
                                match result {
                                    Ok(response) if Instant::now() < deadline => response,
                                    _ => error_response(&worker_id, 504, "Request timeout"),
                                }
                            };
                            (worker_id, response)
                        });
                        active.insert(request_id, handle);
                    }
                    Ok(ServerMessage::CancelRequest { request_id }) => {
                        if let Some(handle) = active.get(&request_id) {
                            // Keep the slot occupied until the aborted task is reaped.
                            handle.abort();
                        }
                    }
                    Ok(_) => {
                        warn!("Unexpected message type from server");
                    }
                    Err(e) => {
                        error!("Failed to parse message: {}", e);
                    }
                }
            }
            Ok(Message::Ping(data)) => {
                // Server sent a ping (heartbeat) - respond with pong to confirm we're alive
                if ws_msg_tx.send(Message::Pong(data)).is_err() {
                    error!("Failed to send pong: channel closed");
                    break;
                }
            }
            Ok(Message::Pong(_)) => {
                // Pong response (unusual - server shouldn't send pongs, but handle it)
                // No action needed
            }
            Ok(Message::Close(_)) => {
                info!("Server closed connection");
                break;
            }
            Err(e) => {
                error!("WebSocket error: {}", e);
                break;
            }
            _ => {}
        }
    }

    workers.shutdown().await;
    writer.abort();
    if !writer_finished {
        let _ = writer.await;
    }
    info!("Tunnel closed");
    exit_code
}

fn error_response(request_id: &str, status: u16, message: &str) -> ClientMessage {
    ClientMessage::HttpResponse {
        request_id: request_id.to_string(),
        status,
        headers: HashMap::new(),
        body: message.as_bytes().to_vec(),
    }
}

fn send_response(tx: &mpsc::UnboundedSender<Message>, response: ClientMessage) -> Result<(), ()> {
    tx.send(Message::Text(serde_json::to_string(&response).unwrap()))
        .map_err(|_| ())
}

/// Keep untrusted request targets confined to the path/query of the configured destination.
fn local_request_uri(port: u16, target: &str) -> Option<hyper::Uri> {
    // Only origin-form is supported. Reject fragments explicitly because the URI
    // parser would otherwise silently discard them. Leading // and @ within a
    // path are valid here: they never participate in authority parsing.
    if !target.starts_with('/') || target.contains('#') {
        return None;
    }

    hyper::Uri::builder()
        .scheme("http")
        .authority(format!("localhost:{port}"))
        .path_and_query(target)
        .build()
        .ok()
}

struct LocalRequest {
    request_id: String,
    method: String,
    uri: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// Forward an HTTP request to localhost
async fn forward_request(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    port: u16,
    request: LocalRequest,
    deadline: Instant,
) -> ClientMessage {
    let LocalRequest {
        request_id,
        method,
        uri,
        headers,
        body,
    } = request;
    // Validate here even when the tunnel server has already checked the target.
    let Some(local_uri) = local_request_uri(port, &uri) else {
        warn!("Rejected invalid or unsupported request target");
        return ClientMessage::HttpResponse {
            request_id: request_id.to_string(),
            status: 400,
            headers: HashMap::new(),
            body: b"Invalid request target: expected an origin-form path and query".to_vec(),
        };
    };

    let method = match method.as_str() {
        "GET" => hyper::Method::GET,
        "POST" => hyper::Method::POST,
        "PUT" => hyper::Method::PUT,
        "DELETE" => hyper::Method::DELETE,
        "PATCH" => hyper::Method::PATCH,
        "HEAD" => hyper::Method::HEAD,
        "OPTIONS" => hyper::Method::OPTIONS,
        _ => hyper::Method::GET,
    };

    let mut request_builder = Request::builder().method(method).uri(local_uri);

    // Add headers (skip Host header as it will be set automatically)
    for (key, value) in headers {
        if key.to_lowercase() != "host" {
            request_builder = request_builder.header(key, value);
        }
    }

    let request = match request_builder.body(Full::new(Bytes::from(body))) {
        Ok(req) => req,
        Err(e) => {
            error!("Failed to build request: {}", e);
            return ClientMessage::HttpResponse {
                request_id: request_id.to_string(),
                status: 500,
                headers: HashMap::new(),
                body: b"Failed to build request".to_vec(),
            };
        }
    };

    // Building headers is synchronous; check again immediately before dispatch
    // in case that work consumed the remainder of the request's budget.
    if Instant::now() >= deadline {
        return error_response(&request_id, 504, "Request timeout");
    }

    // Send request
    match client.request(request).await {
        Ok(response) => {
            let status = response.status().as_u16();
            let response_headers: HashMap<String, String> = response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();

            // Read response body
            let body_bytes = match http_body_util::BodyExt::collect(response.into_body()).await {
                Ok(collected) => collected.to_bytes().to_vec(),
                Err(e) => {
                    error!("Failed to read response body: {}", e);
                    return ClientMessage::HttpResponse {
                        request_id: request_id.to_string(),
                        status: 500,
                        headers: HashMap::new(),
                        body: b"Failed to read response body".to_vec(),
                    };
                }
            };

            ClientMessage::HttpResponse {
                request_id: request_id.to_string(),
                status,
                headers: response_headers,
                body: body_bytes,
            }
        }
        Err(e) => {
            error!("Failed to forward request: {}", e);
            ClientMessage::HttpResponse {
                request_id: request_id.to_string(),
                status: 502,
                headers: HashMap::new(),
                body: format!("Failed to connect to localhost:{}", port).into_bytes(),
            }
        }
    }
}
