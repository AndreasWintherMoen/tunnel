use futures_util::{SinkExt, StreamExt};
use protocol::{unix_time_millis, ClientMessage, ServerMessage, PROTOCOL_VERSION};
use std::{collections::HashMap, io::ErrorKind, net::TcpListener as StdListener, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    time::{timeout, Duration},
};
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

async fn receive(ws: &mut WebSocketStream<TcpStream>) -> ClientMessage {
    let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
        panic!("Expected a protocol response");
    };
    serde_json::from_str(&text).unwrap()
}

async fn send_request(ws: &mut WebSocketStream<TcpStream>, method: &str, target: &str) {
    let message = ServerMessage::HttpRequest {
        request_id: target.to_string(),
        expires_at_unix_ms: unix_time_millis() + 30_000,
        method: method.to_string(),
        uri: target.to_string(),
        headers: HashMap::from([("Host".to_string(), "untrusted.invalid:1234".to_string())]),
        body: Vec::new(),
    };
    ws.send(Message::Text(serde_json::to_string(&message).unwrap()))
        .await
        .unwrap();
}

fn assert_response(response: ClientMessage, target: &str, expected_status: u16) {
    let ClientMessage::HttpResponse {
        request_id, status, ..
    } = response
    else {
        panic!("Expected an HTTP response for {target:?}");
    };
    assert_eq!(request_id, target);
    assert_eq!(status, expected_status, "target: {target:?}");
}

fn assert_no_connection(listener: &StdListener) {
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        result => panic!("Rejected target opened an HTTP connection: {result:?}"),
    }
}

// A mock WebSocket server bypasses all tunnel-server validation, exercising the
// real client's destination boundary with two distinct loopback destinations.
#[tokio::test]
async fn protocol_targets_cannot_change_the_local_destination() {
    timeout(Duration::from_secs(10), async {
        let local = StdListener::bind("127.0.0.1:0").unwrap();
        local.set_nonblocking(true).unwrap();
        let port = local.local_addr().unwrap().port();
        let alternate = StdListener::bind("127.0.0.1:0").unwrap();
        alternate.set_nonblocking(true).unwrap();
        let alternate_address = alternate.local_addr().unwrap();
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();

        let mut child = Command::new(env!("CARGO_BIN_EXE_tunnel-client"))
            .args([
                &port.to_string(),
                "target-test",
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
        assert!(matches!(
            receive(&mut ws).await,
            ClientMessage::Register { .. }
        ));
        ws.send(Message::Text(
            serde_json::to_string(&ServerMessage::RegisterResponse {
                success: true,
                error: None,
                protocol_version: PROTOCOL_VERSION,
            })
            .unwrap(),
        ))
        .await
        .unwrap();

        for (method, target) in [
            ("GET", format!("@{alternate_address}")),
            ("GET", format!("@{alternate_address}/private")),
            ("CONNECT", alternate_address.to_string()),
            ("GET", format!("http://{alternate_address}/private")),
            (
                "GET",
                format!("http://localhost:{port}@{alternate_address}/private"),
            ),
            ("GET", format!("https://{alternate_address}/private")),
            ("OPTIONS", "*".to_string()),
            ("GET", "".to_string()),
            ("GET", "relative/path".to_string()),
            ("GET", "?query=only".to_string()),
            ("GET", "/path#fragment".to_string()),
            ("GET", "/path?query=value#fragment".to_string()),
            ("GET", "/bad path".to_string()),
            ("GET", "/bad\r\npath".to_string()),
        ] {
            send_request(&mut ws, method, &target).await;
            assert_response(receive(&mut ws).await, &target, 400);
            assert_no_connection(&local);
            assert_no_connection(&alternate);
        }

        let local = TcpListener::from_std(local).unwrap();
        for target in [
            "/".to_string(),
            "/?signature=a%2Bb&retry=1".to_string(),
            format!("/@{alternate_address}/private"),
            format!("//{alternate_address}/private?next=http://{alternate_address}/@user"),
            "/hooks/user@example.com//event?encoded=%2F%40%23&empty=".to_string(),
            "/trailing?".to_string(),
        ] {
            send_request(&mut ws, "GET", &target).await;
            // Observe the actual HTTP request, including its Host and raw target.
            let (mut stream, _) = local.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 8192, "HTTP headers too large");
            }
            let request = String::from_utf8(request).unwrap();
            assert_eq!(
                request.lines().next().unwrap(),
                format!("GET {target} HTTP/1.1")
            );
            assert!(request
                .lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("host: localhost:{port}"))));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            assert_response(receive(&mut ws).await, &target, 200);
            assert_no_connection(&alternate);
        }

        ws.close(None).await.unwrap();
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .expect("Client request-target regression test timed out");
}
