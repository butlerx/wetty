//! `GET {base}/ws`: a terminal over a WebSocket.
//!
//! Binary frames carry terminal bytes both ways; text frames carry JSON
//! control messages ([`ClientEvent::control`], [`ServerControl`]). The server
//! pings every `ping_interval` and drops a browser that stays silent for
//! `ping_timeout` past that.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::response::Response;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::time::{Instant, MissedTickBehavior};

use super::{Browser, Delivery, Outgoing, Session, deliver, start};
use crate::models::protocol::{MAX_CONTROL_BYTES, MAX_TERMINAL_INPUT_BYTES};
use crate::models::{ClientEvent, ServerControl};
use crate::services::commands::Connection;
use crate::state::AppState;

/// Upgrades the request, then runs a session over the socket.
pub async fn upgrade(
    upgrade: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Browser(connection): Browser,
) -> Response {
    upgrade
        .protocols(["wetty"])
        .max_message_size(MAX_TERMINAL_INPUT_BYTES.max(MAX_CONTROL_BYTES))
        .on_upgrade(move |socket| run(socket, state, connection))
}

/// Why a socket closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The session finished: the command exited.
    SessionOver,
    /// The browser closed the socket, or the connection broke.
    BrowserGone,
    /// No pong within the ping timeout.
    Silent,
    /// The server is stopping.
    Shutdown,
    Unauthorized,
}

async fn run(socket: WebSocket, state: Arc<AppState>, connection: Connection) {
    let terminals = state.terminals();
    let (interval, timeout) = (terminals.ping_interval(), terminals.ping_timeout());
    let authorization = connection.authorization.clone();
    let expired = async move {
        match authorization {
            Some(authorization) => authorization.expired().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(expired);
    let Session { inbox, mut outbox } = start(&state, connection);
    let (mut sink, mut stream) = socket.split();

    let mut ping = tokio::time::interval_at(Instant::now() + interval, interval);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_heard = Instant::now();
    let shutdown = terminals.shutdown().wait();
    tokio::pin!(shutdown);

    let end = loop {
        tokio::select! {
            biased;
            () = &mut expired => break End::Unauthorized,
            () = &mut shutdown => break End::Shutdown,
            outgoing = outbox.recv() => {
                let Some(outgoing) = outgoing else { break End::SessionOver };
                tokio::select! {
                    biased;
                    () = &mut expired => break End::Unauthorized,
                    () = &mut shutdown => break End::Shutdown,
                    sent = sink.send(frame(outgoing)) => if sent.is_err() { break End::BrowserGone; },
                }
            }
            message = stream.next() => {
                let event = match message {
                    Some(Ok(Message::Binary(bytes))) => ClientEvent::input(bytes.into()),
                    Some(Ok(Message::Text(text))) => ClientEvent::control(text.as_bytes()),
                    // axum answers pings itself; any frame shows the browser is there.
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                        last_heard = Instant::now();
                        continue;
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break End::BrowserGone,
                };
                last_heard = Instant::now();
                match deliver(&inbox, event) {
                    Delivery::Ended => break End::SessionOver,
                    Delivery::Invalid => tracing::debug!("ignoring an invalid message"),
                    Delivery::Queued | Delivery::Busy => {}
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > interval + timeout {
                    break End::Silent;
                }
                tokio::select! {
                    biased;
                    () = &mut expired => break End::Unauthorized,
                    () = &mut shutdown => break End::Shutdown,
                    sent = sink.send(Message::Ping(Bytes::new())) => if sent.is_err() { break End::BrowserGone; },
                }
            }
        }
    };

    tracing::info!(?end, "websocket closed");
    // Dropping the inbox ends the session, if it hasn't ended already.
    drop(inbox);
    let close = match end {
        End::SessionOver => Some((close_code::NORMAL, "session over")),
        End::Shutdown => Some((close_code::AWAY, "server shutting down")),
        End::Unauthorized => Some((4001, "Authentication expired")),
        End::Silent => Some((close_code::POLICY, "no pong within the ping timeout")),
        End::BrowserGone => None,
    };
    if let Some((code, reason)) = close {
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            sink.send(Message::Close(Some(frame))),
        )
        .await;
    }
}

/// What a session sends, as a WebSocket frame.
fn frame(outgoing: Outgoing) -> Message {
    match outgoing {
        Outgoing::Data(text) => Message::Binary(Bytes::from(text)),
        Outgoing::Login => Message::Text(ServerControl::Login.json().into()),
        Outgoing::Logout => Message::Text(ServerControl::Logout.json().into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_binary_and_control_is_text() {
        assert_eq!(
            frame(Outgoing::Data("hi".into())),
            Message::Binary(Bytes::from_static(b"hi"))
        );
        assert_eq!(
            frame(Outgoing::Login),
            Message::Text(r#"{"type":"login"}"#.into())
        );
    }
}
