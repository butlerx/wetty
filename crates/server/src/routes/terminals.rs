//! Terminal sessions, over a WebSocket or, where a proxy blocks those, an
//! event stream with POSTs:
//!
//! - `GET {base}/ws`: a WebSocket ([`websocket`]).
//! - `GET {base}/events`, `POST {base}/input`, `POST {base}/control`: the
//!   fallback ([`events`]).
//!
//! Both feed the same [`SessionService`](crate::services::sessions::SessionService):
//! a transport turns what the browser sends into [`Incoming`] messages, and
//! what the session sends ([`Outgoing`]) into frames or events.

pub mod events;
pub mod websocket;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::routing::{get, post};
use http::request::Parts;
use tokio::sync::mpsc;
use tower_http::limit::RequestBodyLimitLayer;

use crate::config::{AuthMode, BasePath};
use crate::models::ClientEvent;
use crate::models::protocol::MAX_TERMINAL_INPUT_BYTES;
use crate::services::auth::{AuthError, Authorized};
use crate::services::commands::{Connection, RemoteUser};
use crate::services::sessions::{Client, Gone, Incoming};
use crate::shutdown::Shutdown;
use crate::state::AppState;

/// Messages waiting for a session. Past this a busy session drops them.
const INBOX: usize = 256;

/// The most terminal output waiting for one browser, in bytes. Flow control
/// keeps a browser that reads well below this: it pauses the terminal at 2 MiB
/// of UTF-16 units, at most 6 MiB as UTF-8, and little more is then under way.
const MAX_QUEUED_OUTPUT: usize = 16 * 1024 * 1024;

/// The paths a browser opens a terminal through, under the base path. The
/// origin guard covers every one.
pub const PATHS: [&str; 4] = ["/ws", "/events", "/input", "/control"];

/// The terminal routes. They stay outside the page stack's timeout and
/// compression: a session lasts as long as the user wants, and a compressed
/// event stream would sit in the compressor's buffer.
pub fn routes(base: &BasePath) -> Router<Arc<AppState>> {
    Router::new()
        .route(&base.join("/ws"), get(websocket::upgrade))
        .route(&base.join("/events"), get(events::stream))
        .route(&base.join("/input"), post(events::input))
        .route(&base.join("/control"), post(events::control))
        // A paste, plus room for the request around it.
        .layer(RequestBodyLimitLayer::new(MAX_TERMINAL_INPUT_BYTES + 1024))
}

/// What both transports share: the heartbeat, the shutdown signal that
/// closes every terminal, and the sessions open over event streams.
#[derive(Debug, Clone)]
pub struct Terminals {
    ping_interval: Duration,
    ping_timeout: Duration,
    shutdown: Shutdown,
    streams: events::Streams,
}

impl Terminals {
    #[must_use]
    pub fn new(ping_interval: Duration, ping_timeout: Duration, shutdown: Shutdown) -> Self {
        Self {
            ping_interval,
            ping_timeout,
            shutdown,
            streams: events::Streams::default(),
        }
    }

    /// How often a WebSocket is pinged, and an event stream sends a keepalive.
    #[must_use]
    pub fn ping_interval(&self) -> Duration {
        self.ping_interval
    }

    /// How long past a ping a silent WebSocket is kept.
    #[must_use]
    pub fn ping_timeout(&self) -> Duration {
        self.ping_timeout
    }

    #[must_use]
    pub fn shutdown(&self) -> Shutdown {
        self.shutdown.clone()
    }

    #[must_use]
    pub fn streams(&self) -> &events::Streams {
        &self.streams
    }
}

/// What a session sends its browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Data(String),
    Login,
    /// The session is over, and why unless its program ended.
    Logout(Option<String>),
}

/// The [`Client`] both transports hand a session: it queues what the session
/// sends for the transport to deliver. Flow control relies on the browser's own
/// acknowledgements, so the queue has a limit as well: a browser past it is
/// treated as gone, which ends its session.
#[derive(Debug)]
struct Outbox {
    queue: mpsc::UnboundedSender<Outgoing>,
    /// Bytes of output in the queue.
    queued: Arc<AtomicUsize>,
}

/// The transport's end of an [`Outbox`].
#[derive(Debug)]
struct Outgoings {
    queue: mpsc::UnboundedReceiver<Outgoing>,
    queued: Arc<AtomicUsize>,
}

impl Outgoings {
    /// The next thing to send; `None` once the session is over. Cancel safe.
    async fn recv(&mut self) -> Option<Outgoing> {
        let outgoing = self.queue.recv().await?;
        if let Outgoing::Data(text) = &outgoing {
            self.queued.fetch_sub(text.len(), Ordering::Relaxed);
        }
        Some(outgoing)
    }
}

fn outbox() -> (Outbox, Outgoings) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let queued = Arc::new(AtomicUsize::new(0));
    (
        Outbox {
            queue: sender,
            queued: queued.clone(),
        },
        Outgoings {
            queue: receiver,
            queued,
        },
    )
}

impl Client for Outbox {
    fn data(&self, text: &str) -> Result<(), Gone> {
        if text.is_empty() {
            return Ok(());
        }
        // Counted before it is queued, so the other end never takes off more
        // than was added. Nothing is queued after a refusal: the session ends.
        let queued = self.queued.fetch_add(text.len(), Ordering::Relaxed) + text.len();
        if queued > MAX_QUEUED_OUTPUT {
            tracing::warn!("the browser isn't reading its terminal's output; ending the session");
            return Err(Gone);
        }
        self.queue
            .send(Outgoing::Data(text.to_owned()))
            .map_err(|_| Gone)
    }

    fn login(&self) -> Result<(), Gone> {
        self.queue.send(Outgoing::Login).map_err(|_| Gone)
    }

    fn logout(&self, reason: Option<&str>) {
        let _ = self.queue.send(Outgoing::Logout(reason.map(Into::into)));
    }
}

/// A started session: where to send the browser's messages, and what the
/// session sends back.
struct Session {
    inbox: mpsc::Sender<Incoming>,
    outbox: Outgoings,
}

/// Starts a session for `connection` in the background.
fn start(state: &AppState, connection: Connection) -> Session {
    let (inbox, events) = mpsc::channel(INBOX);
    let (outbox, outgoing) = outbox();
    let sessions = state.sessions().clone();
    tokio::spawn(async move { sessions.run(outbox, connection, events).await });
    Session {
        inbox,
        outbox: outgoing,
    }
}

/// Queues `event` for a session, or says why it couldn't.
fn deliver(inbox: &mpsc::Sender<Incoming>, event: Option<ClientEvent>) -> Delivery {
    let Some(event) = event else {
        return Delivery::Invalid;
    };
    match inbox.try_send(Incoming::Event(event)) {
        Ok(()) => Delivery::Queued,
        Err(mpsc::error::TrySendError::Full(_)) => {
            tracing::warn!("session busy; dropping a message");
            Delivery::Busy
        }
        Err(mpsc::error::TrySendError::Closed(_)) => Delivery::Ended,
    }
}

/// What became of a browser's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Queued,
    /// Malformed or out of range: dropped.
    Invalid,
    /// The session's inbox is full: dropped.
    Busy,
    /// The session is over.
    Ended,
}

/// The page the client says the terminal is on (`?page=/ssh/bob?command=top`),
/// as a URL the session reads like a `Referer`. Browsers don't reliably send
/// a `Referer` on a WebSocket handshake, so the client names its page. Only a
/// path is taken: the session needs nothing from the host.
fn page(query: Option<&str>) -> Option<String> {
    let page = url::form_urlencoded::parse(query?.as_bytes())
        .find(|(key, _)| key == "page")?
        .1;
    (page.starts_with('/') && !page.starts_with("//")).then(|| format!("http://localhost{page}"))
}

/// What the request says about the browser, for the session's command.
#[derive(Debug, Clone)]
pub struct Browser(Connection);

impl FromRequestParts<Arc<AppState>> for Browser {
    type Rejection = AuthError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let result = (|| {
            let peer = parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0);
            let authorization = Authorized::from_guard(&parts.extensions)?;
            // With a proxy configured, only the identity it vouched for counts.
            let auth = state.auth().config();
            let remote_user = match auth.mode {
                AuthMode::Disabled => {
                    RemoteUser::from_headers(&parts.headers, &auth.identity_header)
                }
                AuthMode::Proxy => RemoteUser::Absent,
            };
            let selectors = parts
                .uri
                .query()
                .map(|query| {
                    url::form_urlencoded::parse(query.as_bytes())
                        .into_owned()
                        .collect::<HashMap<_, _>>()
                })
                .unwrap_or_default();
            let connection = Connection {
                referer: page(parts.uri.query())
                    .or_else(|| {
                        parts
                            .headers
                            .get("referer")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned)
                    })
                    // Or a base of `/ssh/prod` would read as a page naming the user `prod`.
                    .map(|url| state.page().base().strip_from(&url)),
                remote_address: peer.map(|peer| peer.ip()),
                remote_user,
                // Identity comes from AuthService, never a browser-provided username header.
                authorization: Some(authorization),
                session_id: selectors.get("session_id").cloned(),
                block_id: selectors.get("block_id").cloned(),
            };
            Ok(Self(connection))
        })();
        std::future::ready(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_outbox_reports_a_gone_browser() {
        let (outbox, rx) = outbox();
        outbox.data("hi").unwrap();
        outbox.data("").unwrap();
        drop(rx);
        assert!(outbox.data("lost").is_err());
        assert!(outbox.login().is_err());
    }

    #[tokio::test]
    async fn output_nobody_reads_is_bounded_and_reading_it_makes_room() {
        let (outbox, mut outgoing) = outbox();
        let half = "a".repeat(MAX_QUEUED_OUTPUT / 2);
        // Far more than the limit in all, but never at once.
        for _ in 0..4 {
            outbox.data(&half).expect("room");
            outbox.data(&half).expect("room");
            outgoing.recv().await.expect("queued");
            outgoing.recv().await.expect("queued");
        }
        outbox.data(&half).expect("room");
        outbox.data(&half).expect("room");
        assert!(outbox.data("a").is_err());
    }

    #[test]
    fn the_page_parameter_stands_in_for_the_referer() {
        assert_eq!(
            page(Some("page=%2Fwetty%2Fssh%2Fbob%3Fcommand%3Dtop")).as_deref(),
            Some("http://localhost/wetty/ssh/bob?command=top")
        );
        assert_eq!(page(Some("other=1")), None);
        assert_eq!(page(None), None);
        // A host would change nothing, but only paths are taken.
        assert_eq!(page(Some("page=%2F%2Fevil.example%2Fssh%2Fbob")), None);
        assert_eq!(page(Some("page=https%3A%2F%2Fevil.example%2F")), None);
    }

    #[tokio::test]
    async fn delivery_says_what_became_of_a_message() {
        let (tx, rx) = mpsc::channel(1);
        let input = || ClientEvent::input(b"x".to_vec());
        assert_eq!(deliver(&tx, None), Delivery::Invalid);
        assert_eq!(deliver(&tx, input()), Delivery::Queued);
        assert_eq!(deliver(&tx, input()), Delivery::Busy);
        drop(rx);
        assert_eq!(deliver(&tx, input()), Delivery::Ended);
    }
}
