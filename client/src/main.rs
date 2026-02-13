use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::Request;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use protocol::{ClientMessage, ServerMessage};
use std::collections::HashMap;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::{error, info, warn};

#[derive(Parser, Debug)]
#[command(name = "tunnel-client")]
#[command(about = "HTTP tunnel client - forwards requests to localhost", long_about = None)]
struct Args {
    /// Subdomain to claim (e.g., "slack-webhook" for slack-webhook.tunnel.winthermoen.no)
    #[arg(short, long)]
    subdomain: String,

    /// Local port to forward requests to
    #[arg(short, long)]
    port: u16,

    /// Server WebSocket URL
    #[arg(short = 'w', long, default_value = "wss://tunnel.winthermoen.no")]
    server: String,
}

#[tokio::main]
async fn main() {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tunnel_client=info".into()),
        )
        .init();

    let args = Args::parse();

    info!("Connecting to tunnel server: {}", args.server);
    info!("Subdomain: {}", args.subdomain);
    info!("Local port: {}", args.port);

    // Connect to server
    let (ws_stream, _) = match connect_async(&args.server).await {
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
        subdomain: args.subdomain.clone(),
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
                Ok(ServerMessage::RegisterResponse { success, error }) => {
                    if success {
                        info!("Successfully registered subdomain: {}", args.subdomain);
                        info!(
                            "Tunnel active: https://{}.tunnel.winthermoen.no -> localhost:{}",
                            args.subdomain, args.port
                        );
                    } else {
                        error!("Failed to register subdomain: {}", error.unwrap_or_default());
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
    tokio::spawn(async move {
        while let Some(msg) = ws_msg_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    // Use channel for sending data messages
    let ws_msg_tx_data = ws_msg_tx;

    // Handle incoming requests
    while let Some(result) = ws_rx.next().await {
        match result {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<ServerMessage>(&text) {
                    Ok(ServerMessage::HttpRequest {
                        request_id,
                        method,
                        uri,
                        headers,
                        body,
                    }) => {
                        info!("Received request: {} {}", method, uri);

                        // Forward request to localhost
                        let response = forward_request(
                            &http_client,
                            &request_id,
                            args.port,
                            &method,
                            &uri,
                            headers,
                            body,
                        )
                        .await;

                        // Send response back to server
                        let response_json = serde_json::to_string(&response).unwrap();
                        if ws_msg_tx_data.send(Message::Text(response_json)).is_err() {
                            error!("Failed to send response: channel closed");
                            break;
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
                if ws_msg_tx_data.send(Message::Pong(data)).is_err() {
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

    info!("Tunnel closed");
}

/// Forward an HTTP request to localhost
async fn forward_request(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    request_id: &str,
    port: u16,
    method: &str,
    uri: &str,
    headers: HashMap<String, String>,
    body: Vec<u8>,
) -> ClientMessage {
    // Build request to localhost
    let url = format!("http://localhost:{}{}", port, uri);

    let method = match method {
        "GET" => hyper::Method::GET,
        "POST" => hyper::Method::POST,
        "PUT" => hyper::Method::PUT,
        "DELETE" => hyper::Method::DELETE,
        "PATCH" => hyper::Method::PATCH,
        "HEAD" => hyper::Method::HEAD,
        "OPTIONS" => hyper::Method::OPTIONS,
        _ => hyper::Method::GET,
    };

    let mut request_builder = Request::builder().method(method).uri(&url);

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
                body: format!("Failed to connect to localhost:{}", port)
                    .into_bytes(),
            }
        }
    }
}
