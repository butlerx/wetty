//! Socket.IO sessions against a running server, over a raw WebSocket.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use wetty_server::{Running, StartConfig};

use crate::{ORIGIN, command_config, server_config};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn server(user: Option<&str>) -> Running {
    wetty_server::start(StartConfig {
        server: server_config("/"),
        commands: command_config(user),
    })
    .await
    .expect("server starts")
}

fn address(running: &Running) -> SocketAddr {
    running.local_addr.expect("a TCP address")
}

async fn open(address: SocketAddr, origin: Option<&str>) -> Result<Socket, WsError> {
    let mut request = format!("ws://{address}/socket.io/?EIO=4&transport=websocket")
        .into_client_request()
        .expect("valid request");
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().expect("valid header"));
    }
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await?;
    // Engine.IO open, then Socket.IO connect to the default namespace.
    let open = next_text(&mut socket).await;
    assert!(open.starts_with('0'), "engine.io open: {open}");
    socket
        .send(Message::text("40"))
        .await
        .expect("send connect");
    let connected = next_text(&mut socket).await;
    assert!(
        connected.starts_with("40"),
        "socket.io connect: {connected}"
    );
    Ok(socket)
}

/// The next text frame, answering pings.
async fn next_text(socket: &mut Socket) -> String {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a frame in time")
            .expect("socket open")
            .expect("frame");
        if let Message::Text(text) = frame {
            if text.as_str() == "2" {
                socket.send(Message::text("3")).await.expect("pong");
                continue;
            }
            return text.as_str().to_owned();
        }
    }
}

/// Collects `data` events until `event` arrives, returning the data seen.
async fn until_event(socket: &mut Socket, event: &str) -> String {
    let mut data = String::new();
    loop {
        let packet = next_text(socket).await;
        let Some(payload) = packet.strip_prefix("42") else {
            continue;
        };
        let args: Vec<serde_json::Value> = serde_json::from_str(payload).expect("event json");
        match args.first().and_then(serde_json::Value::as_str) {
            Some("data") => data.push_str(
                args.get(1)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
            ),
            Some(name) if name == event => return data,
            _ => {}
        }
    }
}

async fn emit(socket: &mut Socket, event: &str, args: &[serde_json::Value]) {
    let packet = std::iter::once(serde_json::Value::from(event))
        .chain(args.iter().cloned())
        .collect::<Vec<_>>();
    socket
        .send(Message::text(format!(
            "42{}",
            serde_json::Value::Array(packet)
        )))
        .await
        .expect("send event");
}

#[tokio::test]
async fn an_unlisted_origin_cannot_open_a_terminal() {
    let running = server(Some("alice")).await;
    let refused = open(address(&running), Some("https://evil.example.com")).await;
    assert!(matches!(refused, Err(WsError::Http(response)) if response.status() == 403));
    running.trigger.fire();
}

#[tokio::test]
async fn a_request_without_an_origin_is_refused_by_default() {
    let running = server(Some("alice")).await;
    let refused = open(address(&running), None).await;
    assert!(matches!(refused, Err(WsError::Http(response)) if response.status() == 403));
    running.trigger.fire();
}

#[tokio::test]
async fn without_a_user_the_browser_is_asked_then_ssh_runs_and_the_session_ends() {
    let running = server(None).await;
    let mut socket = open(address(&running), Some(ORIGIN))
        .await
        .expect("allowed origin connects");

    let prompt = next_text(&mut socket).await;
    assert!(prompt.contains("Enter your username: "), "{prompt}");
    emit(&mut socket, "input", &["bob".into()]).await;
    emit(&mut socket, "input", &["\r".into()]).await;

    let echoed = until_event(&mut socket, "login").await;
    assert!(echoed.contains("bob"), "{echoed}");
    // Nothing listens on port 1, so ssh reports it and exits.
    let output = until_event(&mut socket, "logout").await;
    assert!(
        output.to_lowercase().contains("port 1"),
        "ssh output: {output}"
    );
    running.trigger.fire();
}

#[tokio::test]
async fn invalid_events_are_ignored_and_the_session_keeps_working() {
    let running = server(None).await;
    let mut socket = open(address(&running), Some(ORIGIN))
        .await
        .expect("allowed origin connects");
    next_text(&mut socket).await;

    emit(
        &mut socket,
        "resize",
        &[serde_json::json!({"cols": -1, "rows": "x"})],
    )
    .await;
    emit(&mut socket, "commit", &[serde_json::json!(-5)]).await;
    emit(&mut socket, "input", &[serde_json::json!(42)]).await;
    emit(&mut socket, "input", &["eve\r".into()]).await;

    let echoed = until_event(&mut socket, "login").await;
    assert!(echoed.contains("eve"), "{echoed}");
    running.trigger.fire();
}

#[tokio::test]
async fn shutdown_closes_open_sessions_and_stops_the_server() {
    let running = server(None).await;
    let mut socket = open(address(&running), Some(ORIGIN))
        .await
        .expect("allowed origin connects");
    next_text(&mut socket).await;
    running.trigger.fire();
    let stopped = tokio::time::timeout(Duration::from_secs(5), running.task).await;
    assert!(
        matches!(stopped, Ok(Ok(Ok(())))),
        "server didn't stop cleanly: {stopped:?}"
    );
}
