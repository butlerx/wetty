//! Terminal sessions against a running server, over each transport.

use std::net::{SocketAddr, TcpListener};
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, Stream, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use wetty_server::config::server::MissingOrigin;
use wetty_server::config::{Listen, OriginPolicy};
use wetty_server::error::Error;
use wetty_server::{Running, StartConfig};

use crate::{ORIGIN, command_config, server_config};

const WAIT: Duration = Duration::from_secs(10);

async fn server(user: Option<&str>) -> Running {
    server_under("/", user).await
}

async fn server_under(base: &str, user: Option<&str>) -> Running {
    wetty_server::start(StartConfig::new(server_config(base), command_config(user)))
        .await
        .expect("server starts")
}

fn address(running: &Running) -> SocketAddr {
    running.local_addr.expect("a TCP address")
}

/// What the browser sees, whichever the transport.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Data(String),
    Login,
    Logout(Option<String>),
}

/// The next thing the browser sees.
async fn next_seen(next: &mut (impl Stream<Item = Seen> + Unpin)) -> Seen {
    tokio::time::timeout(WAIT, next.next())
        .await
        .expect("an event in time")
        .expect("still open")
}

/// Collects the terminal output of a session that can't reach its SSH server,
/// checking that the end of the session says why too.
async fn output_until_refused(next: &mut (impl Stream<Item = Seen> + Unpin)) -> String {
    let mut output = String::new();
    loop {
        match next_seen(next).await {
            Seen::Data(text) => output.push_str(&text),
            Seen::Logout(reason) => {
                let reason = reason.expect("a reason");
                assert!(reason.starts_with("ssh: connect to host "), "{reason}");
                assert!(output.contains(&reason), "{output}");
                return output;
            }
            Seen::Login => {}
        }
    }
}

/// Collects terminal output until `until` arrives, returning the output.
async fn output_until(next: &mut (impl Stream<Item = Seen> + Unpin), until: &Seen) -> String {
    let mut output = String::new();
    loop {
        match next_seen(next).await {
            Seen::Data(text) => output.push_str(&text),
            seen if &seen == until => return output,
            _ => {}
        }
    }
}

fn control(json: &str) -> Seen {
    let value: serde_json::Value = serde_json::from_str(json).expect("control json");
    match value["type"].as_str() {
        Some("login") => Seen::Login,
        Some("logout") => Seen::Logout(value["reason"].as_str().map(Into::into)),
        other => panic!("unknown control message {other:?}"),
    }
}

mod websocket {
    use super::*;

    type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

    async fn open(address: SocketAddr, origin: Option<&str>) -> Result<Socket, WsError> {
        open_path(address, "/ws", origin).await
    }

    async fn open_path(
        address: SocketAddr,
        path: &str,
        origin: Option<&str>,
    ) -> Result<Socket, WsError> {
        let mut request = format!("ws://{address}{path}")
            .into_client_request()
            .expect("valid request");
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().expect("valid header"));
        }
        tokio_tungstenite::connect_async(request)
            .await
            .map(|(socket, _)| socket)
    }

    /// The socket's frames as what the browser sees. tungstenite answers
    /// pings itself while the stream is polled.
    fn seen(socket: &mut Socket) -> impl Stream<Item = Seen> + Unpin + '_ {
        socket
            .filter_map(|frame| async move {
                match frame.ok()? {
                    Message::Binary(bytes) => {
                        Some(Seen::Data(String::from_utf8(bytes.into()).expect("utf-8")))
                    }
                    Message::Text(text) => Some(control(text.as_str())),
                    _ => None,
                }
            })
            .boxed()
    }

    async fn send(socket: &mut Socket, message: Message) {
        socket.send(message).await.expect("send");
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

        let prompt = next_seen(&mut seen(&mut socket)).await;
        assert!(
            matches!(&prompt, Seen::Data(text) if text.contains("Enter your username: ")),
            "{prompt:?}"
        );
        send(&mut socket, Message::binary(b"bob".to_vec())).await;
        send(&mut socket, Message::binary(b"\r".to_vec())).await;

        let echoed = output_until(&mut seen(&mut socket), &Seen::Login).await;
        assert_eq!(echoed, "bob\r\n");
        let output = output_until_refused(&mut seen(&mut socket)).await;
        assert!(
            output.starts_with("ssh: connect to host 127.0.0.1 port 1: "),
            "{output}"
        );
        assert!(
            output.to_lowercase().contains("connection refused"),
            "{output}"
        );
        running.trigger.fire();
    }

    #[tokio::test]
    async fn the_page_names_the_user_without_a_referer() {
        let running = server(None).await;
        let mut socket = open_path(address(&running), "/ws?page=%2Fssh%2Falice", Some(ORIGIN))
            .await
            .expect("allowed origin connects");
        assert_eq!(next_seen(&mut seen(&mut socket)).await, Seen::Login);
        let output = output_until_refused(&mut seen(&mut socket)).await;
        assert!(!output.contains("Enter your username"), "{output}");
        assert!(
            output.to_lowercase().contains("connection refused"),
            "{output}"
        );
        running.trigger.fire();
    }

    #[tokio::test]
    async fn a_base_path_that_looks_like_a_user_page_names_no_user() {
        let running = server_under("/ssh/prod", None).await;
        let mut socket = open_path(
            address(&running),
            "/ssh/prod/ws?page=%2Fssh%2Fprod",
            Some(ORIGIN),
        )
        .await
        .expect("allowed origin connects");
        let prompt = next_seen(&mut seen(&mut socket)).await;
        assert!(
            matches!(&prompt, Seen::Data(text) if text.contains("Enter your username: ")),
            "{prompt:?}"
        );
        running.trigger.fire();
    }

    #[tokio::test]
    async fn invalid_messages_are_ignored_and_the_session_keeps_working() {
        let running = server(None).await;
        let mut socket = open(address(&running), Some(ORIGIN))
            .await
            .expect("allowed origin connects");

        send(
            &mut socket,
            Message::text(r#"{"type":"resize","cols":-1,"rows":"x"}"#),
        )
        .await;
        send(&mut socket, Message::text(r#"{"type":"commit","size":-5}"#)).await;
        send(&mut socket, Message::text("not json")).await;
        send(&mut socket, Message::binary(Vec::new())).await;
        send(
            &mut socket,
            Message::text(r#"{"type":"resize","cols":100,"rows":30}"#),
        )
        .await;
        send(&mut socket, Message::binary(b"eve\r".to_vec())).await;

        let output = output_until_refused(&mut seen(&mut socket)).await;
        assert!(output.contains("Enter your username"), "{output}");
        assert!(output.contains("eve"), "{output}");
        assert!(
            output.to_lowercase().contains("connection refused"),
            "{output}"
        );
        running.trigger.fire();
    }

    #[tokio::test]
    async fn shutdown_closes_open_sessions_and_stops_the_server() {
        let running = server(None).await;
        let mut socket = open(address(&running), Some(ORIGIN))
            .await
            .expect("allowed origin connects");
        socket.next().await;
        running.trigger.fire();
        let stopped = tokio::time::timeout(Duration::from_secs(5), running.task).await;
        assert!(
            matches!(stopped, Ok(Ok(Ok(())))),
            "server didn't stop cleanly: {stopped:?}"
        );
    }
}

mod events {
    use super::*;

    /// An open event stream, and the token that drives its session.
    struct Opened {
        token: String,
        events: Pin<Box<dyn Stream<Item = Seen> + Send>>,
    }

    fn client() -> reqwest::Client {
        reqwest::Client::new()
    }

    async fn open(address: SocketAddr, origin: &str) -> reqwest::Response {
        client()
            .get(format!("http://{address}/events"))
            .header("origin", origin)
            .send()
            .await
            .expect("request")
    }

    /// Parses the stream into events; the `session` event comes first.
    async fn opened(response: reqwest::Response) -> Opened {
        assert_eq!(response.status(), 200);
        let headers = response.headers();
        assert_eq!(headers["content-type"], "text/event-stream");
        assert_eq!(headers["cache-control"], "no-cache, no-transform");
        assert_eq!(headers["x-accel-buffering"], "no");
        assert!(headers.get("content-encoding").is_none());

        let mut events = Box::pin(
            futures_util::stream::unfold(
                (response.bytes_stream(), String::new()),
                |(mut body, mut buffer)| async move {
                    loop {
                        if let Some(end) = buffer.find("\n\n") {
                            let block: String = buffer.drain(..end + 2).collect();
                            return Some((block, (body, buffer)));
                        }
                        let chunk = body.next().await?.ok()?;
                        buffer.push_str(std::str::from_utf8(&chunk).expect("utf-8"));
                    }
                },
            )
            .filter_map(|block| async move { parse(&block) }),
        );
        let (name, token) = tokio::time::timeout(WAIT, events.next())
            .await
            .expect("session event in time")
            .expect("open");
        assert_eq!(name, "session");
        Opened {
            token,
            events: Box::pin(events.map(|(name, data)| match name.as_str() {
                "data" => Seen::Data(serde_json::from_str(&data).expect("a JSON string")),
                _ => control(&data),
            })),
        }
    }

    /// One event block as `(event, data)`; `None` for comments.
    fn parse(block: &str) -> Option<(String, String)> {
        let (mut name, mut data) = (None, Vec::new());
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event: ") {
                name = Some(value.to_owned());
            } else if let Some(value) = line.strip_prefix("data: ") {
                data.push(value);
            }
        }
        Some((name?, data.join("\n")))
    }

    async fn post(
        address: SocketAddr,
        path: &str,
        token: &str,
        body: impl Into<reqwest::Body>,
    ) -> u16 {
        client()
            .post(format!("http://{address}{path}"))
            .header("origin", ORIGIN)
            .header("x-wetty-session", token)
            .body(body)
            .send()
            .await
            .expect("request")
            .status()
            .as_u16()
    }

    #[tokio::test]
    async fn an_unlisted_origin_cannot_open_a_stream_or_post() {
        let running = server(Some("alice")).await;
        let address = address(&running);
        assert_eq!(
            open(address, "https://evil.example.com").await.status(),
            403
        );
        let posted = client()
            .post(format!("http://{address}/input"))
            .header("origin", "https://evil.example.com")
            .body("x")
            .send()
            .await
            .expect("request");
        assert_eq!(posted.status(), 403);
        running.trigger.fire();
    }

    #[tokio::test]
    async fn a_same_origin_stream_without_origin_accepts_an_explicit_default_port() {
        let mut config = server_config("/");
        config.origins =
            OriginPolicy::new(["https://wetty.example.com"], MissingOrigin::SameOriginOnly)
                .expect("valid origins");
        let running = wetty_server::start(StartConfig::new(config, command_config(None)))
            .await
            .expect("server starts");
        let address = address(&running);
        for host in ["wetty.example.com", "wetty.example.com:443"] {
            let response = client()
                .get(format!("http://{address}/events?page=%2F"))
                .header("host", host)
                .header("sec-fetch-site", "same-origin")
                .send()
                .await
                .expect("request");
            // The browser's public HTTPS origin is independent of the plain HTTP
            // connection from its proxy to WeTTY. No Origin header is needed.
            let stream = opened(response).await;
            assert!(!stream.token.is_empty());
            drop(stream);
        }
        running.trigger.fire();
    }

    #[tokio::test]
    async fn a_session_runs_over_the_stream_and_posts() {
        let running = server(None).await;
        let address = address(&running);
        let mut opened = opened(open(address, ORIGIN).await).await;

        let prompt = next_seen(&mut opened.events).await;
        assert!(
            matches!(&prompt, Seen::Data(text) if text.contains("Enter your username: ")),
            "{prompt:?}"
        );
        assert_eq!(
            post(
                address,
                "/control",
                &opened.token,
                r#"{"type":"resize","cols":100,"rows":30}"#
            )
            .await,
            204
        );
        assert_eq!(post(address, "/input", &opened.token, "bob\r").await, 204);

        let output = output_until_refused(&mut opened.events).await;
        assert!(output.contains("bob"), "{output}");
        assert!(
            output.to_lowercase().contains("connection refused"),
            "{output}"
        );
        running.trigger.fire();
    }

    #[tokio::test]
    async fn input_that_leaves_no_name_ends_the_session_instead_of_piling_up() {
        let running = server(None).await;
        let address = address(&running);
        // The stream stays open, and nothing reads it past the token.
        let opened = opened(open(address, ORIGIN).await).await;
        let body = "x\u{7f}".repeat(4096);
        let mut refused = false;
        for _ in 0..50 {
            if post(address, "/input", &opened.token, body.clone()).await == 404 {
                refused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(refused, "the session still takes input");
        running.trigger.fire();
    }

    #[tokio::test]
    async fn a_remote_user_that_cannot_be_used_never_becomes_the_pages_user() {
        let running = server(Some("shared")).await;
        for name in ["josé", "bo+b", ""] {
            let response = client()
                .get(format!(
                    "http://{}/events?page=%2Fssh%2Fbob",
                    address(&running)
                ))
                .header("origin", ORIGIN)
                .header("remote-user", name.as_bytes())
                .send()
                .await
                .expect("request");
            let mut events = opened(response).await.events;
            let reason = loop {
                match next_seen(&mut events).await {
                    Seen::Logout(reason) => break reason.expect("a reason"),
                    Seen::Login => panic!("{name:?} got past the username"),
                    Seen::Data(_) => {}
                }
            };
            assert!(reason.contains("username that can't be used"), "{reason}");
        }
        running.trigger.fire();
    }

    #[tokio::test]
    async fn posts_need_an_open_session_and_a_valid_message() {
        let running = server(None).await;
        let address = address(&running);
        assert_eq!(post(address, "/input", "nope", "x").await, 404);

        let opened = opened(open(address, ORIGIN).await).await;
        assert_eq!(
            post(address, "/control", &opened.token, "not json").await,
            400
        );
        assert_eq!(post(address, "/input", &opened.token, "").await, 400);

        // Closing the stream ends the session and forgets its token.
        let token = opened.token.clone();
        drop(opened);
        let mut status = 0;
        for _ in 0..50 {
            status = post(address, "/input", &token, "x").await;
            if status == 404 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(status, 404);
        running.trigger.fire();
    }

    #[tokio::test]
    async fn shutdown_ends_open_streams() {
        let running = server(None).await;
        let mut opened = opened(open(address(&running), ORIGIN).await).await;
        running.trigger.fire();
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            while opened.events.next().await.is_some() {}
        })
        .await;
        assert!(ended.is_ok(), "the stream outlived shutdown");
        let stopped = tokio::time::timeout(Duration::from_secs(5), running.task).await;
        assert!(matches!(stopped, Ok(Ok(Ok(())))), "{stopped:?}");
    }
}

/// Another process on the loopback port would get every localhost
/// connection: starting on the wildcard address must fail, not shadow it.
#[tokio::test]
async fn a_port_another_process_holds_on_loopback_is_refused() {
    let squatter = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = squatter.local_addr().expect("address").port();
    let mut server = server_config("/");
    server.listen = Listen::Tcp {
        host: "0.0.0.0".into(),
        port,
    };
    let started = wetty_server::start(StartConfig::new(server, command_config(None))).await;
    assert!(matches!(started, Err(Error::Bind { .. })), "{started:?}");
}

#[tokio::test]
async fn the_wildcard_address_still_binds_a_free_port() {
    let mut server = server_config("/");
    server.listen = Listen::Tcp {
        host: "0.0.0.0".into(),
        port: 0,
    };
    let running = wetty_server::start(StartConfig::new(server, command_config(None)))
        .await
        .expect("a free port binds");
    running.trigger.fire();
}
