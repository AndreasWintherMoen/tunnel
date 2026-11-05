use futures_util::{SinkExt, StreamExt};
use protocol::{unix_time_millis, ClientMessage, ServerMessage, PROTOCOL_VERSION};
use std::{collections::HashMap, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{sleep, timeout, Duration, Instant},
};
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

struct Tunnel {
    child: Child,
    ws: WebSocketStream<TcpStream>,
    local: TcpListener,
}

impl Tunnel {
    async fn connect() -> Self {
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_tunnel-client"))
            .args([
                &local.local_addr().unwrap().port().to_string(),
                "lifecycle-test",
                "--server",
                &format!("ws://{}/", control.local_addr().unwrap()),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (stream, _) = control.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
            panic!("Expected registration");
        };
        assert!(matches!(
            serde_json::from_str::<ClientMessage>(&text).unwrap(),
            ClientMessage::Register {
                protocol_version: PROTOCOL_VERSION,
                ..
            }
        ));
        Self { child, ws, local }
    }

    async fn start() -> Self {
        let mut tunnel = Self::connect().await;
        tunnel
            .send(ServerMessage::RegisterResponse {
                success: true,
                error: None,
                protocol_version: PROTOCOL_VERSION,
            })
            .await;
        tunnel
    }

    async fn send(&mut self, message: ServerMessage) {
        self.ws
            .send(Message::Text(serde_json::to_string(&message).unwrap()))
            .await
            .unwrap();
    }

    async fn request(&mut self, id: &str, expires_at_unix_ms: u64) {
        self.send(ServerMessage::HttpRequest {
            request_id: id.to_string(),
            expires_at_unix_ms,
            method: "POST".to_string(),
            uri: format!("/{id}"),
            headers: HashMap::new(),
            body: Vec::new(),
        })
        .await;
    }

    async fn accept(&self, id: &str) -> TcpStream {
        timeout(Duration::from_secs(3), async {
            let (mut stream, _) = self.local.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 8192);
            }
            assert!(String::from_utf8(request)
                .unwrap()
                .starts_with(&format!("POST /{id} HTTP/1.1\r\n")));
            stream
        })
        .await
        .expect("Local request never arrived")
    }

    async fn response(&mut self) -> (String, u16) {
        timeout(Duration::from_secs(4), async {
            loop {
                match self.ws.next().await.unwrap().unwrap() {
                    Message::Text(text) => {
                        let ClientMessage::HttpResponse {
                            request_id, status, ..
                        } = serde_json::from_str(&text).unwrap()
                        else {
                            panic!("Expected response")
                        };
                        return (request_id, status);
                    }
                    Message::Pong(_) => {}
                    message => panic!("Unexpected message: {message:?}"),
                }
            }
        })
        .await
        .expect("Client response timed out")
    }

    async fn pong(&mut self) {
        let payload = b"still-responsive".to_vec();
        self.ws.send(Message::Ping(payload.clone())).await.unwrap();
        timeout(Duration::from_secs(2), async {
            match self.ws.next().await.unwrap().unwrap() {
                Message::Pong(data) if data == payload => {}
                message => panic!("Expected heartbeat response, got {message:?}"),
            }
        })
        .await
        .expect("A local request blocked heartbeat handling");
    }

    async fn no_local_request(&self) {
        assert!(
            timeout(Duration::from_millis(100), self.local.accept())
                .await
                .is_err(),
            "Rejected/expired work reached the local app"
        );
    }

    async fn close(mut self) {
        self.ws.close(None).await.unwrap();
        assert!(timeout(Duration::from_secs(3), self.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
    }
}

async fn reply(stream: &mut TcpStream) {
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .await
        .unwrap();
}

async fn assert_closed(stream: &mut TcpStream) {
    let mut byte = [0];
    let result = timeout(Duration::from_secs(3), stream.read(&mut byte))
        .await
        .expect("Cancelled local operation kept its connection open");
    assert!(
        matches!(result, Ok(0) | Err(_)),
        "Unexpected local response data"
    );
}

#[tokio::test]
async fn eight_workers_keep_control_responsive_and_reject_excess_work() {
    timeout(Duration::from_secs(15), async {
        let mut tunnel = Tunnel::start().await;
        let mut held = Vec::new();
        for i in 0..8 {
            let id = format!("held-{i}");
            tunnel.request(&id, unix_time_millis() + 30_000).await;
            held.push(tunnel.accept(&id).await);
        }
        tunnel.pong().await;
        tunnel
            .request("overloaded", unix_time_millis() + 30_000)
            .await;
        assert_eq!(tunnel.response().await, ("overloaded".into(), 503));
        tunnel.no_local_request().await;

        // Complete a later request while the first one remains stalled.
        reply(&mut held[7]).await;
        assert_eq!(tunnel.response().await, ("held-7".into(), 200));
        tunnel
            .request("after-completion", unix_time_millis() + 30_000)
            .await;
        let mut completed = tunnel.accept("after-completion").await;
        reply(&mut completed).await;
        assert_eq!(tunnel.response().await, ("after-completion".into(), 200));

        // Refill the eighth slot, then cancel another request to recover capacity.
        tunnel.request("refill", unix_time_millis() + 30_000).await;
        let mut refill = tunnel.accept("refill").await;
        tunnel
            .send(ServerMessage::CancelRequest {
                request_id: "held-0".into(),
            })
            .await;
        assert_closed(&mut held[0]).await;
        tunnel
            .request("after-cancel", unix_time_millis() + 30_000)
            .await;
        let mut cancelled_slot = tunnel.accept("after-cancel").await;
        reply(&mut cancelled_slot).await;
        assert_eq!(tunnel.response().await, ("after-cancel".into(), 200));
        tunnel.no_local_request().await;

        // Closing the control connection cancels all still-running workers.
        tunnel.close().await;
        for stream in &mut held[1..7] {
            assert_closed(stream).await;
        }
        assert_closed(&mut refill).await;
    })
    .await
    .expect("Concurrency regression test timed out");
}

#[tokio::test]
async fn shared_expiry_covers_headers_and_body_and_expired_posts_never_start() {
    timeout(Duration::from_secs(12), async {
        let mut tunnel = Tunnel::start().await;
        tunnel
            .request("already-expired", unix_time_millis() - 1)
            .await;
        assert_eq!(tunnel.response().await, ("already-expired".into(), 504));
        tunnel.no_local_request().await;

        let started = Instant::now();
        let expiry = unix_time_millis() + 1800;
        tunnel.request("headers-stalled", expiry).await;
        let mut headers = tunnel.accept("headers-stalled").await;
        tunnel.request("body-stalled", expiry).await;
        let mut body = tunnel.accept("body-stalled").await;
        // Consume part of the budget before delivering headers. Body collection
        // must use the original expiry, not start another timeout here.
        sleep(Duration::from_millis(900)).await;
        body.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nx")
            .await
            .unwrap();
        tunnel.pong().await;
        let mut responses = vec![tunnel.response().await, tunnel.response().await];
        responses.sort();
        assert_eq!(
            responses,
            vec![
                ("body-stalled".into(), 504),
                ("headers-stalled".into(), 504)
            ]
        );
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "The client restarted the request budget"
        );
        assert_closed(&mut headers).await;
        assert_closed(&mut body).await;

        tunnel
            .request("after-expiry", unix_time_millis() + 30_000)
            .await;
        let mut recovered = tunnel.accept("after-expiry").await;
        reply(&mut recovered).await;
        assert_eq!(tunnel.response().await, ("after-expiry".into(), 200));
        tunnel.no_local_request().await;
        tunnel.close().await;
    })
    .await
    .expect("Expiry regression test timed out");
}

#[tokio::test]
async fn legacy_server_is_rejected_before_forwarding() {
    timeout(Duration::from_secs(5), async {
        let mut tunnel = Tunnel::connect().await;
        tunnel
            .ws
            .send(Message::Text(
                r#"{"type":"register_response","success":true,"error":null}"#.into(),
            ))
            .await
            .unwrap();
        assert!(!tunnel.child.wait().await.unwrap().success());
        tunnel.no_local_request().await;
    })
    .await
    .expect("Protocol compatibility test timed out");
}
