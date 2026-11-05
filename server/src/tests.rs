use super::*;
use std::{
    pin::Pin,
    task::{Context, Poll},
};

#[tokio::test(start_paused = true)]
async fn forwarding_uses_one_thirty_second_deadline_and_sends_cancellation() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pending_requests = Arc::new(RwLock::new(HashMap::new()));
    let state = AppState {
        clients: Arc::new(RwLock::new(HashMap::from([(
            "test".into(),
            ClientConnection {
                tx,
                pending_requests: pending_requests.clone(),
            },
        )]))),
        website: website::router(time::OffsetDateTime::now_utc()),
    };
    let started = Instant::now();
    let wall_started = unix_time_millis();
    let handler = tokio::spawn(http_handler(
        State(state),
        Request::builder()
            .uri("/webhook")
            .header("host", "test.tunnel.winthermoen.no")
            .body(axum::body::Body::empty())
            .unwrap(),
    ));
    let SocketMessage::Protocol {
        message:
            ServerMessage::HttpRequest {
                request_id,
                expires_at_unix_ms,
                ..
            },
        deadline: Some(deadline),
    } = rx.recv().await.unwrap()
    else {
        panic!("Expected a request with a deadline")
    };
    assert_eq!(deadline, started + Duration::from_secs(30));
    assert!((wall_started + 30_000..=unix_time_millis() + 30_000).contains(&expires_at_unix_ms));
    tokio::time::advance(Duration::from_secs(29)).await;
    tokio::task::yield_now().await;
    assert!(
        !handler.is_finished(),
        "Server ended the request before its budget elapsed"
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(handler.await.unwrap().status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(pending_requests.read().await.is_empty());
    assert!(matches!(rx.recv().await.unwrap(), SocketMessage::Protocol {
        message: ServerMessage::CancelRequest { request_id: cancelled },
        deadline: None,
    } if cancelled == request_id));
}

fn queued_request(id: &str, deadline: Instant) -> SocketMessage {
    SocketMessage::Protocol {
        message: ServerMessage::HttpRequest {
            request_id: id.into(),
            expires_at_unix_ms: unix_time_millis() + 30_000,
            method: "POST".into(),
            uri: "/webhook".into(),
            headers: HashMap::new(),
            body: Vec::new(),
        },
        deadline: Some(deadline),
    }
}

#[tokio::test(start_paused = true)]
async fn socket_writer_discards_work_that_expired_in_its_queue() {
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(queued_request(
        "expired",
        Instant::now() + Duration::from_secs(30),
    ))
    .unwrap();
    tx.send(queued_request(
        "live",
        Instant::now() + Duration::from_secs(60),
    ))
    .unwrap();
    drop(tx);
    tokio::time::advance(Duration::from_secs(31)).await;
    let (sink, mut output) = mpsc::unbounded_channel();
    write_messages(RecordingSink(sink), rx).await;
    let mut messages = Vec::new();
    while let Some(message) = output.recv().await {
        messages.push(message);
    }
    assert_eq!(messages.len(), 1);
    let Message::Text(text) = &messages[0] else {
        panic!("Expected text")
    };
    assert!(
        matches!(serde_json::from_str::<ServerMessage>(text).unwrap(),
        ServerMessage::HttpRequest { request_id, .. } if request_id == "live")
    );
}

struct RecordingSink(mpsc::UnboundedSender<Message>);

impl Sink<Message> for RecordingSink {
    type Error = std::convert::Infallible;
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        self.0.send(message).unwrap();
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

// A peer/socket which never becomes writable must not extend a request's budget.
struct StalledSink;

impl Sink<Message> for StalledSink {
    type Error = std::convert::Infallible;
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Pending
    }
    fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), Self::Error> {
        unreachable!("Stalled socket became writable")
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Pending
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_request_write_ends_at_the_original_deadline() {
    let (tx, rx) = mpsc::unbounded_channel();
    let started = Instant::now();
    tx.send(queued_request("stalled", started + Duration::from_secs(30)))
        .unwrap();
    tokio::time::advance(Duration::from_secs(20)).await;
    write_messages(StalledSink, rx).await;
    assert_eq!(Instant::now() - started, Duration::from_secs(30));
}

#[tokio::test]
async fn legacy_client_is_rejected_without_claiming_its_name() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let state = AppState {
            clients: Arc::new(RwLock::new(HashMap::new())),
            website: website::router(time::OffsetDateTime::now_utc()),
        };
        let app = Router::new()
            .route("/", any(root_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            r#"{"type":"register","subdomain":"legacy"}"#.into(),
        ))
        .await
        .unwrap();
        let tokio_tungstenite::tungstenite::Message::Text(text) = ws.next().await.unwrap().unwrap()
        else {
            panic!("Expected registration rejection")
        };
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            ServerMessage::RegisterResponse {
                success: false,
                protocol_version: PROTOCOL_VERSION,
                ..
            }
        ));
        assert!(state.clients.read().await.is_empty());
        server.abort();
        let _ = server.await;
    })
    .await
    .expect("Registration test timed out");
}
