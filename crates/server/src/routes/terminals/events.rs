//! A terminal for browsers behind proxies that block `WebSockets`.
//!
//! - `GET {base}/events` opens a session and streams it as server-sent
//!   events: a `session` event with the session's token, then `data` events
//!   (a JSON string of terminal output) and `login`/`logout`. An `expired`
//!   event comes last when the visit is no longer signed in.
//! - `POST {base}/input` sends terminal bytes; `POST {base}/control` sends a
//!   JSON control message. Both name the session in [`SESSION_HEADER`].
//!
//! The session ends when the stream closes.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use tokio::sync::mpsc;

use super::{Browser, Delivery, Outgoing, Session, deliver, start};
use crate::models::{ClientEvent, ServerControl};
use crate::random::random_hex;
use crate::routes::problem::problem;
use crate::services::auth::{AuthError, Authorized};
use crate::services::sessions::Incoming;
use crate::state::AppState;

/// Names the session a POST is for: the token from the `session` event.
pub const SESSION_HEADER: &str = "x-wetty-session";

/// Some proxies hold back a response until its first couple of kilobytes
/// arrive. A comment this long gets the stream past them.
const PADDING: usize = 2048;

/// The sessions open over event streams, by token.
#[derive(Debug, Clone, Default)]
pub struct Streams(Arc<Mutex<HashMap<String, StreamEntry>>>);

#[derive(Debug, Clone)]
struct StreamEntry {
    inbox: mpsc::Sender<Incoming>,
    owner: String,
}

impl Streams {
    fn insert(&self, inbox: mpsc::Sender<Incoming>, owner: String) -> Option<Registration> {
        let token = random_hex::<16>().ok()?;
        self.lock()
            .insert(token.clone(), StreamEntry { inbox, owner });
        Some(Registration {
            streams: self.clone(),
            token,
        })
    }

    fn get(&self, token: &str, owner: &str) -> Option<mpsc::Sender<Incoming>> {
        self.lock()
            .get(token)
            .filter(|entry| entry.owner == owner)
            .map(|entry| entry.inbox.clone())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, StreamEntry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many sessions are open over event streams.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A session's place in [`Streams`]. Dropped with its stream, which drops
/// the session's inbox and so ends the session.
#[derive(Debug)]
struct Registration {
    streams: Streams,
    token: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.streams.lock().remove(&self.token);
    }
}

/// `GET {base}/events`: starts a session and streams it.
pub async fn stream(State(state): State<Arc<AppState>>, Browser(connection): Browser) -> Response {
    let terminals = state.terminals();
    let Some(authorization) = connection.authorization.clone() else {
        return AuthError::Unauthorized.into_response();
    };
    let owner = authorization.identity().username.clone();
    let Session { inbox, outbox } = start(&state, connection);
    let Some(registration) = terminals.streams().insert(inbox, owner) else {
        return problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "no-randomness",
            "The system couldn't supply random bytes for a session token",
        );
    };
    tracing::info!("event stream opened");

    let opening = [
        Event::default().comment(" ".repeat(PADDING)),
        Event::default().event("session").data(&registration.token),
    ];
    let events = stream::iter(opening)
        .chain(stream::unfold(
            Some((outbox, registration, authorization)),
            |open| async move {
                let (mut outbox, registration, authorization) = open?;
                tokio::select! {
                    biased;
                    () = authorization.expired() => Some((expired(), None)),
                    outgoing = outbox.recv() => {
                        Some((event(outgoing?), Some((outbox, registration, authorization))))
                    }
                }
            },
        ))
        .map(Ok::<_, Infallible>)
        .take_until(terminals.shutdown().wait());
    sse(events, terminals.ping_interval())
}

/// The stream as a response that no proxy buffers or rewrites.
fn sse(
    events: impl Stream<Item = Result<Event, Infallible>> + Send + 'static,
    keepalive: Duration,
) -> Response {
    let headers = [
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-transform"),
        ),
        (
            http::HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        ),
    ];
    let sse = Sse::new(events).keep_alive(KeepAlive::new().interval(keepalive));
    (headers, sse).into_response()
}

/// Tells the browser to sign in again, as close code 4001 does on a
/// `WebSocket`: a stream that only ended would look like a lost connection.
fn expired() -> Event {
    Event::default()
        .event("expired")
        .data("Authentication expired")
}

/// What a session sends, as an event. Event data can't be empty, or the
/// browser drops the event, so control events carry their JSON.
fn event(outgoing: Outgoing) -> Event {
    let control =
        |control: &ServerControl| Event::default().event(control.name()).data(control.json());
    match outgoing {
        Outgoing::Data(text) => Event::default()
            .event("data")
            .data(serde_json::Value::String(text).to_string()),
        Outgoing::Login => control(&ServerControl::Login),
        Outgoing::Logout(reason) => control(&ServerControl::Logout { reason }),
    }
}

/// `POST {base}/input`: terminal bytes for a session.
pub async fn input(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    post(
        &state,
        &headers,
        &authorized.identity().username,
        ClientEvent::input(body.into()),
    )
}

/// `POST {base}/control`: a JSON control message for a session.
pub async fn control(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    post(
        &state,
        &headers,
        &authorized.identity().username,
        ClientEvent::control(&body),
    )
}

fn post(
    state: &AppState,
    headers: &HeaderMap,
    owner: &str,
    event: Option<ClientEvent>,
) -> Response {
    let inbox = headers
        .get(SESSION_HEADER)
        .and_then(|token| token.to_str().ok())
        .and_then(|token| state.terminals().streams().get(token, owner));
    let Some(inbox) = inbox else {
        return problem(
            StatusCode::NOT_FOUND,
            "session-not-found",
            "No open session has this token: open a new event stream",
        );
    };
    match deliver(&inbox, event) {
        Delivery::Queued => StatusCode::NO_CONTENT.into_response(),
        Delivery::Invalid => problem(
            StatusCode::BAD_REQUEST,
            "invalid-message",
            "The body isn't a message the terminal accepts",
        ),
        Delivery::Busy => problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "session-busy",
            "The session is behind: send again shortly",
        ),
        Delivery::Ended => problem(
            StatusCode::NOT_FOUND,
            "session-not-found",
            "The session is over: open a new event stream",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registration_leaves_with_its_stream() {
        let streams = Streams::default();
        let (tx, _rx) = mpsc::channel(1);
        let registration = streams.insert(tx, "alice".into()).unwrap();
        assert!(streams.get(&registration.token, "alice").is_some());
        assert!(streams.get(&registration.token, "bob").is_none());
        drop(registration);
        assert!(streams.is_empty());
    }
}
