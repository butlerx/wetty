//! Socket.IO at `{base}/socket.io`: each connection is a terminal session.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::ConnectInfo;
use serde_json::Value;
use socketioxide::SocketIo;
use socketioxide::extract::{Data, SocketRef};
use socketioxide::layer::SocketIoLayer;
use tokio::sync::mpsc;

use crate::config::ServerConfig;
use crate::models::protocol::events;
use crate::models::{ClientEvent, Commit, Dimensions, TerminalInput};
use crate::services::commands::Connection;
use crate::services::sessions::{Client, Gone, Incoming};
use crate::state::AppState;

/// Socket.IO's own default packet ceiling, so large pastes keep working.
const MAX_PAYLOAD: u64 = 1_000_000;
/// Events waiting for a session. Past this a busy session drops events.
const INBOX: usize = 256;

/// The Socket.IO layer, and the handle that closes its connections.
pub fn layer(state: Arc<AppState>, server: &ServerConfig) -> (SocketIoLayer, SocketIo) {
    let (layer, io) = SocketIo::builder()
        .req_path(server.base.join("/socket.io"))
        .ping_interval(server.ping_interval)
        .ping_timeout(server.ping_timeout)
        .max_payload(MAX_PAYLOAD)
        .build_layer();
    io.ns("/", move |socket: SocketRef| connect(socket, &state));
    (layer, io)
}

/// Starts a session for a new connection, and routes its events to it.
fn connect(socket: SocketRef, state: &Arc<AppState>) {
    tracing::info!(socket = %socket.id, "connection accepted");
    let connection = connection(&socket);
    let (inbox, events) = mpsc::channel(INBOX);

    on_event(&socket, events::INPUT, &inbox, |args| {
        TerminalInput::parse(args).map(ClientEvent::Input)
    });
    on_event(&socket, events::RESIZE, &inbox, |args| {
        Dimensions::parse(args).map(ClientEvent::Resize)
    });
    on_event(&socket, events::COMMIT, &inbox, |args| {
        Commit::parse(args).map(ClientEvent::Commit)
    });
    socket.on_disconnect({
        let inbox = inbox.clone();
        move || async move {
            let _ = inbox.send(Incoming::Disconnected).await;
        }
    });

    let sessions = state.sessions().clone();
    tokio::spawn(async move { sessions.run(SocketClient(socket), connection, events).await });
}

/// Parses `event`'s arguments with `parse` and queues the result; drops what doesn't parse.
fn on_event(
    socket: &SocketRef,
    event: &'static str,
    inbox: &mpsc::Sender<Incoming>,
    parse: fn(Vec<Value>) -> Option<ClientEvent>,
) {
    let inbox = inbox.clone();
    socket.on(event, move |Data::<Value>(payload)| {
        let args = match payload {
            Value::Array(args) => args,
            arg => vec![arg],
        };
        let Some(parsed) = parse(args) else {
            tracing::debug!(event, "ignoring invalid event");
            return;
        };
        if inbox.try_send(Incoming::Event(parsed)).is_err() {
            tracing::warn!(event, "session busy; dropping event");
        }
    });
}

/// What the handshake says about the browser.
fn connection(socket: &SocketRef) -> Connection {
    let parts = socket.req_parts();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    Connection {
        referer: header("referer"),
        remote_user: header("remote-user"),
        remote_address: parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip()),
    }
}

/// A session's browser, over Socket.IO.
struct SocketClient(SocketRef);

impl Client for SocketClient {
    fn data(&self, text: &str) -> Result<(), Gone> {
        if text.is_empty() {
            return Ok(());
        }
        self.0.emit(events::DATA, text).map_err(|_| Gone)
    }

    fn login(&self) -> Result<(), Gone> {
        self.0.emit(events::LOGIN, &()).map_err(|_| Gone)
    }

    fn logout(&self) {
        let _ = self.0.emit(events::LOGOUT, &());
    }
}
